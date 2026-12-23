// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { SelectedMachineContext } from "./selected-machine.js"
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { createDataStore, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import { DataProvider } from "./data/data-context.js"
import { AppsSettings } from "./settings-apps.js"

test("row 1163: reopening Settings > Apps renders remembered installations on the first frame before effects run", async t => {
  const kernelId = "k-1163" as KernelId
  const kernel: OutlineKernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1040 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
    heartbeatAt: Date.now(),
    lastSeenAt: Date.now(),
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  store.put(appInstallationsResource, kernelId, undefined, [
    {
      installationId: "inst-bg",
      appId: "com.chariox.github-events",
      name: "GitHub Events",
      hasView: false,
      hasActiveRelease: true,
      dataKept: true,
      admissionPaused: false,
      version: "1.0.0",
    },
    {
      installationId: "inst-ui",
      appId: "com.chariox.todo-demo",
      name: "Todo Board",
      hasView: true,
      hasActiveRelease: true,
      dataKept: true,
      admissionPaused: false,
      version: "1.2.0",
    },
  ])

  let watchCalls = 0
  const navigator = {
    watchKernelResource: () => {
      watchCalls++
      return () => {}
    },
    // An older kernel: it refuses the App agent-permission list (row 1473) as unknown.
    requestKernel: async () => { throw Error("unknown variant") },
  } as unknown as Navigator

  // 1) Synchronous first render (zero passive effects run): remembered rows are already present.
  const firstFrameHtml = renderToStaticMarkup(
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
        <AppsSettings kernels={[kernel]} host={undefined} navigator={navigator} openApp={() => {}} />
      </SelectedMachineContext.Provider>
    </DataProvider>,
  )
  assert.equal(watchCalls, 0, "renderToStaticMarkup runs no effects")
  assert.match(firstFrameHtml, /data-settings-installed-app="inst-bg"/)
  assert.match(firstFrameHtml, /GitHub Events/)
  assert.match(firstFrameHtml, /Background · Running/)
  assert.match(firstFrameHtml, /data-settings-installed-app="inst-ui"/)
  assert.match(firstFrameHtml, /Todo Board/)
  assert.match(firstFrameHtml, /aria-label="Open Todo Board"/)
  assert.doesNotMatch(firstFrameHtml, /aria-label="Open GitHub Events"/)

  // 2) Mounted component still retains the feed subscription and reacts to subsequent store updates.
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={undefined} navigator={navigator} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  assert.equal(watchCalls, 1, "mounted Settings > Apps retains the kernel resource feed subscription")
  assert.equal(container.querySelectorAll("[data-settings-installed-app]").length, 2)

  await act(async () => {
    store.put(appInstallationsResource, kernelId, undefined, [
      {
        installationId: "inst-bg",
        appId: "com.chariox.github-events",
        name: "GitHub Events",
        hasView: false,
        hasActiveRelease: true,
        dataKept: true,
        admissionPaused: true,
        version: "1.0.0",
      },
    ])
  })
  assert.equal(container.querySelector("[data-settings-installed-app='inst-bg']")?.getAttribute("data-app-state"), "Background · Paused")
})

test("Row 1637: Settings > Apps shows Browser as Stopped when signed-in sites reports the browser is stopped, and Running when ready", async t => {
  const kernelId = "k-1637" as KernelId
  const kernel: OutlineKernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1042 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
    heartbeatAt: Date.now(),
    lastSeenAt: Date.now(),
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  store.put(appInstallationsResource, kernelId, undefined, [])

  let browserReply: unknown = { KernelBrowser: { result: { state: "stopped", sites: [] } } }
  const host = {
    open: () => ({
      client: Promise.resolve({
        send: async () => browserReply,
      }),
      close: async () => {},
    }),
  } as unknown as Parameters<typeof AppsSettings>[0]["host"]
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async () => { throw Error("unknown variant") },
  } as unknown as Navigator

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  // The sites arrive from the machine: wait for the hint they bring, however long that takes.
  const shown = async (hint: string) => {
    while (!container.querySelector(hint)) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  }

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={host} navigator={navigator} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await shown("[data-signed-in-sites-stopped]")
  assert.equal(
    container.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent,
    "Stopped",
    "Browser state label must say Stopped (not Running) when browser is stopped",
  )

  // Now switch host to report ready and remount with a fresh host reference to reload.
  browserReply = { KernelBrowser: { result: { state: "ready", sites: [] } } }
  const readyHost = { ...host } as Parameters<typeof AppsSettings>[0]["host"]
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={readyHost} navigator={navigator} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await shown("[data-signed-in-sites-empty]")
  assert.equal(
    container.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent,
    "Running",
    "Browser state label says Running when browser is ready",
  )
})

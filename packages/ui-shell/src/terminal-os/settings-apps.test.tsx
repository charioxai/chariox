// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { SelectedMachineContext } from "./selected-machine.js"
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { createDataStore, KernelRefusal, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { appInstallationsResource, builtinAppsMissingResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import { DataProvider } from "./data/data-context.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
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
      installationId: "inst-ui",
      appId: "com.chariox.todo-demo",
      name: "Todo Board",
      hasView: true,
      hasActiveRelease: true,
      dataKept: true,
      admissionPaused: false,
      version: "1.2.0+b.f17483bc6392",
      agentGroups: [],
    },
    {
      installationId: "inst-bg",
      appId: "com.chariox.github-events",
      name: "GitHub Events",
      hasView: false,
      hasActiveRelease: true,
      dataKept: true,
      admissionPaused: false,
      version: "1.0.0",
      agentGroups: [],
    },
  ])

  let watchCalls = 0
  const navigator = {
    watchKernelResource: (_kernel: KernelId, resource: { readonly name: string }) => {
      if (resource.name === appInstallationsResource.name) watchCalls++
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

  assert.ok(firstFrameHtml.indexOf("GitHub Events") < firstFrameHtml.indexOf("Todo Board"), "Apps stand by name, whatever order the kernel lists them in")
  assert.match(firstFrameHtml, />v1\.2\.0</, "a person reads the version without the build's name")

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
        agentGroups: [],
      },
    ])
  })
  assert.equal(container.querySelector("[data-settings-installed-app='inst-bg']")?.getAttribute("data-app-state"), "Background · Paused")
})

test("Row 1637: Settings > Apps shows Browser as Stopped when signed-in sites reports the browser is stopped, and Running once it started", { timeout: 30_000 }, async t => {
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
  let opened = 0
  const host = {
    open: () => (opened++, {
      client: Promise.resolve({
        send: async () => browserReply,
      }),
      close: async () => {},
    }),
  } as unknown as Parameters<typeof AppsSettings>[0]["host"]
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_kernel: KernelId, request: object) => {
      if ("KernelBrowser" in request) return browserReply
      throw Error("unknown variant")
    },
  } as unknown as Navigator

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  // The sites arrive from the machine: wait for the hint they bring, however long that takes.
  const shown = async (hint: string) => {
    while (!t.signal.aborted && !container.querySelector(hint)) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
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

  // The person starts the Browser beside this page, which stays open.
  browserReply = { KernelBrowser: { result: { state: "ready", sites: [] } } }
  await shown("[data-signed-in-sites-empty]")
  assert.equal(
    container.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent,
    "Running",
    "Browser state label says Running when browser is ready",
  )
  assert.equal(opened, 1, "asking again uses the connection that is open anyway")
})

test("row 1769: the Browser row says Stopped, with the line to start it, only while the machine says so", async t => {
  const kernel = {
    id: "k-1769" as KernelId, name: "studio", shared: false, connectivity: { state: "connected", protocol: 1063 },
    availability: { listed: true, machineUp: true }, roomList: { state: "ready" }, projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  let running = false
  const host = {
    open: () => ({
      client: Promise.resolve({ send: async () => ({ KernelBrowser: { result: { state: running ? "ready" : "stopped", sites: [] } } }) }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost
  const show = async () => {
    const container = document.createElement("div")
    document.body.append(container)
    const root = createRoot(container)
    t.after(async () => { await act(async () => root.unmount()); container.remove() })
    await act(async () => {
      root.render(
        <DataProvider store={store}>
          <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
            <AppsSettings kernels={[kernel]} host={host} openApp={() => {}} />
          </SelectedMachineContext.Provider>
        </DataProvider>,
      )
    })
    return [container.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, container.querySelector("[data-signed-in-sites-stopped]") !== null]
  }
  assert.deepEqual(await show(), ["Stopped", true])
  running = true
  assert.deepEqual(await show(), ["Running", false])
})

test("row 1867: the Apps page says which built-in Apps the machine could not add, why, and what to do", async t => {
  const kernelId = "k-1867" as KernelId
  const kernel = { id: kernelId, name: "studio", shared: false, connectivity: { state: "connected", protocol: 1086 }, availability: { listed: true, machineUp: true }, roomList: { state: "ready" }, projects: [] } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const notice = "Calendar and Mail could not be added: this machine has no Node.js that Chariox can use. Install Node.js 22 or newer with this machine's package manager, then restart Chariox."
  // Both views read the one answer the machine gives.
  let answer: Record<string, unknown> = { installations: [], builtin_apps_missing: notice }
  const navigator = {
    watchKernelResource: (id: KernelId, resource: typeof builtinAppsMissingResource) => {
      const value = resource.sanitize(answer)
      if (value !== undefined) store.put(resource, id, undefined, value)
      return () => {}
    },
    requestKernel: async () => { throw Error("unknown variant") },
  } as unknown as Navigator
  const show = async () => {
    const host = document.createElement("div")
    document.body.append(host)
    const root = createRoot(host)
    await act(async () => root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={undefined} navigator={navigator} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    ))
    const text = host.querySelector("[data-settings-installed-apps] [data-builtin-apps-missing]")?.textContent ?? null
    await act(async () => root.unmount())
    host.remove()
    return text
  }
  assert.equal(await show(), notice)
  answer = { installations: [], builtin_apps_missing: null }
  assert.equal(await show(), null, "nothing is said once the Apps are there")
})

test("row 2350: Settings > Apps marks an old-contract App as needing an update and offers Update", async t => {
  const kernelId = "k-2350" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1101 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const sanitized = appInstallationsResource.sanitize({
    installations: [
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-old-ui",
        app_id: "com.example.old-ui",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"a".repeat(64)}`,
          schema_version: 1,
          display_name: "Legacy Board",
          has_view: true,
        },
        display_name: "Legacy Board",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-old-bg",
        app_id: "com.example.old-bg",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"b".repeat(64)}`,
          schema_version: 1,
          display_name: "Legacy Worker",
          has_view: false,
        },
        display_name: "Legacy Worker",
        has_view: false,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
      {
        channel: "dev",
        dev_room_id: "room-dev-1",
        installation_id: "inst-old-dev",
        app_id: "com.example.old-dev",
        generation: "1",
        active_release: {
          version: "0.1.0",
          publisher_id: "dev",
          package_digest: `sha256:${"c".repeat(64)}`,
          schema_version: 1,
          display_name: "Local Dev App",
          has_view: true,
        },
        display_name: "Local Dev App",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
    ],
  })
  assert.ok(sanitized)
  store.put(appInstallationsResource, kernelId, undefined, sanitized)

  const storeRequests: Record<string, unknown>[] = []
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string }
        if (storeReq.action === "progress") {
          return { Store: { result: { kind: "progress", installs: [] } } }
        }
        storeRequests.push(req)
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: "req-1",
                phase: "committed",
                installation_id: "inst-old-ui",
                generation: "2",
                interaction_id: null,
                failure: null,
              },
            },
          },
        }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const uiRow = container.querySelector("[data-settings-installed-app='inst-old-ui']")
  const bgRow = container.querySelector("[data-settings-installed-app='inst-old-bg']")
  const devRow = container.querySelector("[data-settings-installed-app='inst-old-dev']")
  assert.equal(uiRow?.querySelector("[data-settings-app-state]")?.textContent, "Needs an update")
  assert.equal(bgRow?.querySelector("[data-settings-app-state]")?.textContent, "Background · Needs an update")
  assert.equal(devRow?.querySelector("[data-settings-app-state]")?.textContent, "Needs an update")
  assert.equal(uiRow?.querySelector("button[data-action='open-installed-app']"), null, "incompatible App cannot be opened")
  assert.equal(devRow?.querySelector("button[data-action='update-installed-app']"), null, "dev-channel App does not offer Store Update")
  const updateBtn = uiRow?.querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")
  assert.ok(updateBtn, "incompatible App offers an Update button on its row")
  await act(async () => { updateBtn.click() })
  assert.equal(storeRequests.length, 1)
  assert.equal((storeRequests[0] as { Store: { action: string; app_id: string } }).Store.action, "install")
  assert.equal((storeRequests[0] as { Store: { action: string; app_id: string } }).Store.app_id, "com.example.old-ui")
})

test("row 2350: Settings > Apps follows an in-flight Store update instead of starting a duplicate install and surfaces GetAppInstallOperation errors", async t => {
  const kernelId = "k-2350-follow" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1108 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const sanitized = appInstallationsResource.sanitize({
    installations: [
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-bg-updating",
        app_id: "com.example.bg-updating",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"d".repeat(64)}`,
          schema_version: 1,
          display_name: "Auto Updating Board",
          has_view: true,
        },
        display_name: "Auto Updating Board",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
    ],
  })
  assert.ok(sanitized)
  store.put(appInstallationsResource, kernelId, undefined, sanitized)

  let progressPolls = 0
  let installCalls = 0
  let opChecks = 0
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string }
        if (storeReq.action === "progress") {
          progressPolls++
          if (progressPolls === 1) {
            return {
              Store: {
                result: {
                  kind: "progress",
                  installs: [{
                    app_id: "com.example.bg-updating",
                    version: "1.1.0",
                    request_id: "store-contract-update-existing",
                    step: "downloading",
                    received_bytes: 512,
                    total_bytes: 1024,
                    failure: null,
                  }],
                },
              },
            }
          }
          // Second poll: progress evicted (e.g. after kernel restart), triggering GetAppInstallOperation fallback.
          return { Store: { result: { kind: "progress", installs: [] } } }
        }
        if (storeReq.action === "install") {
          installCalls++
          throw Error("duplicate install must not be started")
        }
      }
      if ("GetAppInstallOperation" in req) {
        opChecks++
        return { AppRequestFailed: { code: "not_found" } }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const row = container.querySelector("[data-settings-installed-app='inst-bg-updating']")
  const updateBtn = row?.querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")
  assert.ok(updateBtn)
  await act(async () => { updateBtn.click() })
  // Wait for the 400ms poll timer to fire and hit GetAppInstallOperation -> not_found.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 500)) })
  assert.equal(installCalls, 0, "must follow the active background Store update instead of starting a duplicate install")
  assert.equal(opChecks, 1, "must query GetAppInstallOperation when Store progress no longer lists the request")
  const errorEl = container.querySelector("[data-settings-app-update-error='inst-bg-updating']")
  assert.ok(errorEl && errorEl.textContent && errorEl.textContent.length > 0, "must surface an error instead of treating AppRequestFailed as committed")
})

test("row 2586: Settings > Apps shows Start for a Stopped Browser, Starting… while starting, Restart when running, and reverts to Start if stopped again", async t => {
  const kernelId = "k-2586" as KernelId
  const kernel: OutlineKernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1086 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
    heartbeatAt: Date.now(),
    lastSeenAt: Date.now(),
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  store.put(appInstallationsResource, kernelId, undefined, [])

  let browserRunning = false
  let releaseRestart: (() => void) | null = null
  let restartCalls = 0
  const host = {
    open: () => ({
      client: Promise.resolve({
        send: async (request: { KernelBrowser?: { command?: { op?: string } } }) => {
          const op = request.KernelBrowser?.command?.op
          if (op === "restart") {
            restartCalls++
            await new Promise<void>(resolve => { releaseRestart = resolve })
            browserRunning = true
            return { KernelBrowser: { result: { restarted: true } } }
          }
          return { KernelBrowser: { result: { state: browserRunning ? "ready" : "stopped", sites: [] } } }
        },
      }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={host} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  while (!t.signal.aborted && !container.querySelector("[data-signed-in-sites-stopped]")) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  }

  const stateEl = () => container.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent
  const actionBtn = () => container.querySelector<HTMLButtonElement>("[data-settings-app='browser'] [data-action='restart-browser']")!

  assert.equal(stateEl(), "Stopped")
  assert.equal(actionBtn().textContent, "Start", "Stopped Browser must offer a Start button, not Restart")
  assert.equal(actionBtn().getAttribute("aria-label"), "Start the browser")
  assert.equal(actionBtn().disabled, false)

  // Click Start: enters Starting… and disables the button until the kernel finishes starting Chrome.
  await act(async () => { actionBtn().click() })
  assert.equal(restartCalls, 1)
  assert.equal(stateEl(), "Starting…")
  assert.equal(actionBtn().textContent, "Start")
  assert.equal(actionBtn().disabled, true)

  // Kernel completes starting the browser and signed-in sites refreshes to ready.
  await act(async () => {
    releaseRestart?.()
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  while (!t.signal.aborted && !container.querySelector("[data-signed-in-sites-empty]")) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  }
  assert.equal(stateEl(), "Started")
  assert.equal(actionBtn().textContent, "Restart", "Running Browser must show Restart")
  assert.equal(actionBtn().getAttribute("aria-label"), "Restart the browser")
  assert.equal(actionBtn().disabled, false)

  // Click Restart on a running browser: enters Restarting…, then Restarted.
  releaseRestart = null
  await act(async () => { actionBtn().click() })
  assert.equal(restartCalls, 2)
  assert.equal(stateEl(), "Restarting…")
  assert.equal(actionBtn().textContent, "Restart")
  assert.equal(actionBtn().disabled, true)

  await act(async () => {
    releaseRestart?.()
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(stateEl(), "Restarted")
  assert.equal(actionBtn().textContent, "Restart")
  assert.equal(actionBtn().disabled, false)

  // If Start completes but the follow-up status check still reports stopped, the row reverts to Stopped + Start.
  const hostStoppedAfterRestart = {
    open: () => ({
      client: Promise.resolve({
        send: async (request: { KernelBrowser?: { command?: { op?: string } } }) => {
          if (request.KernelBrowser?.command?.op === "restart") return { KernelBrowser: { result: { restarted: true } } }
          return { KernelBrowser: { result: { state: "stopped", sites: [] } } }
        },
      }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost
  const c2 = document.createElement("div")
  document.body.append(c2)
  const r2 = createRoot(c2)
  t.after(async () => { await act(async () => r2.unmount()); c2.remove() })
  await act(async () => {
    r2.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => undefined }}>
          <AppsSettings kernels={[kernel]} host={hostStoppedAfterRestart} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  while (!t.signal.aborted && !c2.querySelector("[data-signed-in-sites-stopped]")) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  }
  const btn2 = () => c2.querySelector<HTMLButtonElement>("[data-settings-app='browser'] [data-action='restart-browser']")!
  const st2 = () => c2.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent
  assert.equal(st2(), "Stopped")
  assert.equal(btn2().textContent, "Start")
  await act(async () => {
    btn2().click()
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(st2(), "Stopped", "if Browser is still stopped after Start, row must not stay stuck on Started")
  assert.equal(btn2().textContent, "Start")
})

test("row 2350: Settings > Apps shares in-flight Store progress with needsUpdate rows even when auto-update watching is active", async t => {
  const kernelId = "k-2350-mixed" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1108 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const sanitized = appInstallationsResource.sanitize({
    installations: [
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-healthy",
        app_id: "com.example.healthy",
        generation: "1",
        active_release: {
          version: "2.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"a".repeat(64)}`,
          schema_version: 1,
          display_name: "Healthy App",
          has_view: true,
        },
        display_name: "Healthy App",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: false,
        events: [],
        agent_groups: [],
      },
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-mixed-updating",
        app_id: "com.example.mixed-updating",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"b".repeat(64)}`,
          schema_version: 1,
          display_name: "Mixed Updating App",
          has_view: true,
        },
        display_name: "Mixed Updating App",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
    ],
  })
  assert.ok(sanitized)
  store.put(appInstallationsResource, kernelId, undefined, sanitized)

  let progressPolls = 0
  let installCalls = 0
  let opChecks = 0
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string }
        if (storeReq.action === "progress") {
          progressPolls++
          if (progressPolls === 1) {
            return {
              Store: {
                result: {
                  kind: "progress",
                  installs: [{
                    app_id: "com.example.mixed-updating",
                    version: "1.1.0",
                    request_id: "store-mixed-in-flight",
                    step: "downloading",
                    received_bytes: 512,
                    total_bytes: 1024,
                    failure: null,
                  }],
                },
              },
            }
          }
          return { Store: { result: { kind: "progress", installs: [] } } }
        }
        if (storeReq.action === "install") {
          installCalls++
          throw Error("duplicate install must not be started")
        }
      }
      if ("GetAppInstallOperation" in req) {
        opChecks++
        return { AppRequestFailed: { code: "not_found" } }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const row = container.querySelector("[data-settings-installed-app='inst-mixed-updating']")
  const updateBtn = row?.querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")
  assert.ok(updateBtn)
  await act(async () => { updateBtn.click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 500)) })
  assert.equal(installCalls, 0, "must reuse the in-flight Store update observed on mount instead of starting a duplicate install")
  assert.equal(opChecks, 1, "must follow the observed request id to GetAppInstallOperation")
})

test("row 3229: Settings > Apps update asks when its request list changed and keeps the shown version", async t => {
  const kernelId = "k-3229-settings" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1108 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const sanitized = appInstallationsResource.sanitize({
    installations: [{
      channel: "release",
      dev_room_id: null,
      installation_id: "inst-needs-rights",
      app_id: "com.example.needs-rights",
      generation: "1",
      active_release: {
        version: "1.0.0",
        publisher_id: "com.example",
        package_digest: `sha256:${"c".repeat(64)}`,
        schema_version: 1,
        display_name: "Rights App",
        has_view: true,
      },
      display_name: "Rights App",
      has_view: true,
      pending_generation: null,
      admission_paused: false,
      data_kept: false,
      needs_update: true,
      events: [],
      agent_groups: [],
    }],
  })
  assert.ok(sanitized)
  store.put(appInstallationsResource, kernelId, undefined, sanitized)

  const installs: Array<{ requestId: string; version: string | null }> = []
  let staged: { requestId: string; step: string } | null = null
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string; readonly request_id?: string; readonly version?: string }
        if (storeReq.action === "progress") {
          return {
            Store: {
              result: {
                kind: "progress",
                installs: staged ? [{
                  app_id: "com.example.needs-rights",
                  version: "2.0.0",
                  request_id: staged.requestId,
                  step: staged.step,
                  received_bytes: 1024,
                  total_bytes: 1024,
                  failure: null,
                  new_rights: ["Read files"],
                }] : [],
              },
            },
          }
        }
        if (storeReq.action === "install") {
          const requestId = storeReq.request_id ?? ""
          installs.push({ requestId, version: storeReq.version ?? null })
          if (requestId.startsWith("store-contract-update-")) {
            staged = { requestId, step: "awaiting_approval" }
            return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "awaiting_approval" } } } }
          }
          staged = { requestId, step: "installed" }
          return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "committed" } } } }
        }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const row = () => container.querySelector("[data-settings-installed-app='inst-needs-rights']")!
  const updateBtn = () => row().querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")!
  assert.equal(container.querySelector("[data-new-rights='inst-needs-rights']"), null)

  await act(async () => { updateBtn().click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 500)) })
  assert.equal(installs.length, 1)
  assert.ok(installs[0]!.requestId.startsWith("store-contract-update-"))
  assert.match(container.querySelector("[data-new-rights='inst-needs-rights']")?.textContent ?? "", /Read files/)

  await act(async () => { updateBtn().click(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(installs.length, 2)
  assert.ok(installs[1]!.requestId.startsWith("app-update-"))
  assert.equal(installs[1]!.version, "2.0.0")
})

test("row 3229: Settings > Apps update shows the previous version's list again after Not now", async t => {
  const kernelId = "k-3229-declined" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1108 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const sanitized = appInstallationsResource.sanitize({
    installations: [{
      channel: "release",
      dev_room_id: null,
      installation_id: "inst-declined",
      app_id: "com.example.declined",
      generation: "1",
      active_release: {
        version: "1.0.0",
        publisher_id: "com.example",
        package_digest: `sha256:${"d".repeat(64)}`,
        schema_version: 1,
        display_name: "Declined App",
        has_view: true,
      },
      display_name: "Declined App",
      has_view: true,
      pending_generation: null,
      admission_paused: false,
      data_kept: false,
      needs_update: true,
      events: [],
      agent_groups: [],
    }],
  })
  assert.ok(sanitized)
  store.put(appInstallationsResource, kernelId, undefined, sanitized)

  const installs: Array<{ requestId: string; version: string | null }> = []
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string; readonly request_id?: string; readonly version?: string }
        if (storeReq.action === "progress") {
          return {
            Store: {
              result: {
                kind: "progress",
                installs: [{
                  app_id: "com.example.declined",
                  version: "2.0.0",
                  request_id: "store-contract-update-prev",
                  step: "cancelled",
                  received_bytes: 1024,
                  total_bytes: 1024,
                  failure: null,
                  new_rights: ["Read files"],
                }],
              },
            },
          }
        }
        if (storeReq.action === "install") {
          const requestId = storeReq.request_id ?? ""
          installs.push({ requestId, version: storeReq.version ?? null })
          if (requestId.startsWith("store-contract-update-")) {
            throw Object.assign(
              new KernelRefusal("local transport `store_update_declined` failed: The owner answered Not now to the new rights of this version. They can update the App themselves."),
              { code: "local_transport_error" },
            )
          }
          return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "committed" } } } }
        }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const row = () => container.querySelector("[data-settings-installed-app='inst-declined']")!
  const updateBtn = () => row().querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")!

  await act(async () => { updateBtn().click(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(installs.length, 1)
  assert.ok(installs[0]!.requestId.startsWith("store-contract-update-"))
  assert.equal(container.querySelector("[data-settings-app-update-error='inst-declined']")?.textContent ?? null, null)
  assert.match(container.querySelector("[data-new-rights='inst-declined']")?.textContent ?? "", /Read files/)

  await act(async () => { updateBtn().click(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(installs.length, 2)
  assert.ok(installs[1]!.requestId.startsWith("app-update-"))
  assert.equal(installs[1]!.version, "2.0.0")
})

test("row 3229: Settings > Apps update follows the currently shown version after an earlier failed attempt", async t => {
  const kernelId = "k-3229-stale-version" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1108 },
    availability: { listed: true, machineUp: true },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "user-1", persistence: null })
  const makeRecord = (extra: boolean) => appInstallationsResource.sanitize({
    installations: [
      {
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-stale",
        app_id: "com.example.stale",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"e".repeat(64)}`,
          schema_version: 1,
          display_name: "Stale App",
          has_view: true,
        },
        display_name: "Stale App",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: true,
        events: [],
        agent_groups: [],
      },
      ...(extra ? [{
        channel: "release",
        dev_room_id: null,
        installation_id: "inst-other",
        app_id: "com.example.other",
        generation: "1",
        active_release: {
          version: "1.0.0",
          publisher_id: "com.example",
          package_digest: `sha256:${"f".repeat(64)}`,
          schema_version: 1,
          display_name: "Other App",
          has_view: true,
        },
        display_name: "Other App",
        has_view: true,
        pending_generation: null,
        admission_paused: false,
        data_kept: false,
        needs_update: false,
        events: [],
        agent_groups: [],
      }] : []),
    ],
  })!
  store.put(appInstallationsResource, kernelId, undefined, makeRecord(false))

  const installs: Array<{ requestId: string; version: string | null }> = []
  let progressEntry: { requestId: string; version: string; step: string; newRights: string[] } | null = null
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      if ("Store" in req) {
        const storeReq = req.Store as { readonly action?: string; readonly request_id?: string; readonly version?: string }
        if (storeReq.action === "progress") {
          return {
            Store: {
              result: {
                kind: "progress",
                installs: progressEntry ? [{
                  app_id: "com.example.stale",
                  version: progressEntry.version,
                  request_id: progressEntry.requestId,
                  step: progressEntry.step,
                  received_bytes: 1024,
                  total_bytes: 1024,
                  failure: null,
                  new_rights: progressEntry.newRights,
                }] : [],
              },
            },
          }
        }
        if (storeReq.action === "install") {
          const requestId = storeReq.request_id ?? ""
          installs.push({ requestId, version: storeReq.version ?? null })
          if (installs.length === 1) {
            progressEntry = { requestId, version: "2.0.0", step: "awaiting_approval", newRights: ["Read files"] }
            return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "awaiting_approval" } } } }
          }
          if (installs.length === 2) {
            progressEntry = null
            return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "failed", failure: "store_unavailable" } } } }
          }
          progressEntry = { requestId, version: storeReq.version ?? "3.0.0", step: "installed", newRights: ["Write files"] }
          return { Store: { result: { kind: "install_started", operation: { request_id: requestId, phase: "committed" } } } }
        }
      }
      throw Error("unknown variant")
    },
  } as unknown as Navigator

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

  const row = () => container.querySelector("[data-settings-installed-app='inst-stale']")!
  const updateBtn = () => row().querySelector<HTMLButtonElement>("button[data-action='update-installed-app']")!

  // 1) First press surfaces 2.0.0, then confirming 2.0.0 fails and leaves state.kind === "failed" with version "2.0.0".
  await act(async () => { updateBtn().click() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 500)) })
  assert.match(container.querySelector("[data-new-rights='inst-stale']")?.textContent ?? "", /Read files/)
  await act(async () => { updateBtn().click(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.ok(container.querySelector("[data-settings-app-update-error='inst-stale']"))

  // 2) A newer open question for 3.0.0 arrives and is shown on the row.
  progressEntry = { requestId: "store-contract-update-3", version: "3.0.0", step: "awaiting_approval", newRights: ["Write files"] }
  await act(async () => {
    store.put(appInstallationsResource, kernelId, undefined, makeRecord(true))
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.match(container.querySelector("[data-new-rights='inst-stale']")?.textContent ?? "", /Write files/)

  // 3) Pressing Update beside 3.0.0's shown list must request 3.0.0, not the earlier failed 2.0.0.
  await act(async () => { updateBtn().click(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(installs.length, 3)
  assert.ok(installs[2]!.requestId.startsWith("app-update-"))
  assert.equal(installs[2]!.version, "3.0.0")
})

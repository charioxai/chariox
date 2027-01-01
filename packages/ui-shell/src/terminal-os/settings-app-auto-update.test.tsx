// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2350 Piece 2: a failed automatic Store App update leaves the old version openable in
// Settings > Apps and shows one plain sentence with a Try again button (no ask-first switch).
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, type AppInstallationRecord, type KernelId, type KernelRequest, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { appInstallationsResource, builtinAppsMissingResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"

import { DataProvider } from "./data/data-context.js"
import { formatAutoUpdateFailureSentence, setAutoUpdateFailureWatchIntervalForTest } from "./data/use-app-auto-update-failures.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { AppsSettings } from "./settings-apps.js"

const settle = (ms = 50) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

async function mountAppsSettings(
  t: TestContext,
  apps: readonly AppInstallationRecord[],
  requestKernel: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLButtonElement: globalThis.HTMLButtonElement,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLButtonElement: dom.window.HTMLButtonElement,
  })
  const container = dom.window.document.createElement("div")
  dom.window.document.body.appendChild(container)
  const kernelId = "k1" as KernelId
  const kernel = {
    id: kernelId,
    name: "studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1120 },
  } as unknown as OutlineKernel
  const store = createDataStore({ principal: "owner-1", persistence: null })
  store.put(appInstallationsResource, kernelId, undefined, apps)
  store.put(builtinAppsMissingResource, kernelId, undefined, null)

  const navigator = {
    requestKernel: (_id: KernelId, req: KernelRequest) => requestKernel(req as Record<string, unknown>),
    watchKernelResource: () => () => {},
  } as unknown as Navigator

  const opened: string[] = []
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel, select: () => {} }}>
          <AppsSettings
            kernels={[kernel]}
            host={undefined}
            navigator={navigator}
            openApp={(_k, app) => { opened.push(app.installationId) }}
          />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await settle(60)
  return { container, opened, store, kernelId }
}

const sampleApp = (overrides: Partial<AppInstallationRecord> = {}): AppInstallationRecord => ({
  installationId: "inst-todo",
  appId: "com.chariox.todo",
  name: "Todo",
  version: "1.0.0+build42",
  generation: "1",
  channel: "release",
  hasActiveRelease: true,
  hasView: true,
  dataKept: false,
  admissionPaused: false,
  needsUpdate: false,
  agentGroups: [],
  icon: null,
  ...overrides,
})

test("row 2350: failed automatic update keeps the old App openable, shows one plain sentence + Try again, and clears on retry success", async t => {
  let installs: Record<string, unknown>[] = [
    {
      app_id: "com.chariox.todo",
      request_id: "store-auto-update-abc123",
      step: "failed",
      received_bytes: 0,
      total_bytes: null,
      failure: "app_update_migration_failed_INTERNAL_DETAIL",
    },
  ]
  const installRequests: Record<string, unknown>[] = []

  const { container, opened } = await mountAppsSettings(t, [sampleApp()], async request => {
    const storeReq = request.Store as { action?: string; app_id?: string } | undefined
    if (storeReq?.action === "progress") {
      return { Store: { result: { kind: "progress", installs } } }
    }
    if (storeReq?.action === "install") {
      installRequests.push(storeReq as Record<string, unknown>)
      installs = [
        {
          app_id: "com.chariox.todo",
          request_id: "store-manual-retry-1",
          step: "installed",
          received_bytes: 1024,
          total_bytes: 1024,
          failure: null,
        },
      ]
      return {
        Store: {
          result: {
            kind: "install_started",
            operation: {
              request_id: "store-manual-retry-1",
              phase: "preparing",
              installation_id: "inst-todo",
              generation: "2",
              interaction_id: null,
              failure: null,
            },
          },
        },
      }
    }
    return {}
  })

  // Old version stays openable while failed auto-update is reported.
  const openBtn = container.querySelector<HTMLButtonElement>("[data-action='open-installed-app']")
  assert.ok(openBtn, "old version remains openable in Settings > Apps")
  await act(async () => { openBtn.click() })
  assert.deepEqual(opened, ["inst-todo"])

  // One plain sentence inside the App's own row (no separating line, no internal error codes) + Try again button.
  const appRow = container.querySelector<HTMLElement>("[data-settings-installed-app='inst-todo']")
  const failureRow = appRow?.querySelector<HTMLElement>("[data-settings-app-auto-update-failure='inst-todo']")
  assert.ok(failureRow, "renders failed automatic update notice inside the App's own row")
  assert.equal(
    failureRow.querySelector(".settings-app-auto-update-note")?.textContent,
    "Could not update. v1.0.0 keeps working.",
  )
  assert.doesNotMatch(failureRow.textContent ?? "", /app_update_migration_failed|INTERNAL_DETAIL/)

  // No ask-first or auto-update toggle anywhere in Settings > Apps.
  const switches = Array.from(container.querySelectorAll<HTMLInputElement>("input[type='checkbox'][role='switch']"))
  assert.ok(
    switches.every(sw => !/update|ask/i.test(`${sw.getAttribute("aria-label") ?? ""} ${sw.dataset.setting ?? ""}`)),
    "no ask-first or auto-update toggle",
  )

  // Clicking Try again triggers Store install and clears the failure sentence once installed.
  const retryBtn = failureRow.querySelector<HTMLButtonElement>("[data-action='retry-app-auto-update']")
  assert.ok(retryBtn && retryBtn.textContent?.trim() === "Try again")
  await act(async () => { retryBtn.click() })
  await settle(500)
  assert.equal(installRequests.length, 1)
  assert.equal(installRequests[0]?.app_id, "com.chariox.todo")
  assert.ok(!container.querySelector("[data-settings-app-auto-update-failure='inst-todo']"), "failure row disappears after retry succeeds")
})

test("row 2350: successful or manual-only Store progress shows no auto-update failure row", async t => {
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    const storeReq = request.Store as { action?: string } | undefined
    if (storeReq?.action === "progress") {
      return {
        Store: {
          result: {
            kind: "progress",
            installs: [
              { app_id: "com.chariox.todo", request_id: "store-auto-update-1", step: "failed", received_bytes: 0, total_bytes: null, failure: "store_unavailable" },
              { app_id: "com.chariox.todo", request_id: "store-auto-update-2", step: "installed", received_bytes: 512, total_bytes: 512, failure: null },
            ],
          },
        },
      }
    }
    return {}
  })
  assert.ok(!container.querySelector("[data-settings-app-auto-update-failure]"))
  assert.equal(formatAutoUpdateFailureSentence(null), "Could not update. The previous version keeps working.")
})

test("row 3229: a failed update of an App this kernel can no longer run shows its failure row", async t => {
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    const storeReq = request.Store as { action?: string } | undefined
    if (storeReq?.action !== "progress") return {}
    return { Store: { result: { kind: "progress", installs: [
      { app_id: "com.chariox.todo", request_id: "store-contract-update-1", step: "failed", received_bytes: 0, total_bytes: null, failure: "store_unavailable" },
    ] } } }
  })
  assert.ok(container.querySelector("[data-settings-app-auto-update-failure]"))
})

test("row 2350: retry uses store-auto-update- prefix so failed retries persist on reopen, ignores prior failed rows while polling, and drops stale kernel responses", async t => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLButtonElement: globalThis.HTMLButtonElement,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLButtonElement: dom.window.HTMLButtonElement,
  })
  const container = dom.window.document.createElement("div")
  dom.window.document.body.appendChild(container)
  const k1 = { id: "k1" as KernelId, name: "alpha", shared: false, connectivity: { state: "connected", protocol: 1120 } } as unknown as OutlineKernel
  const k2 = { id: "k2" as KernelId, name: "beta", shared: false, connectivity: { state: "connected", protocol: 1120 } } as unknown as OutlineKernel
  const store = createDataStore({ principal: "owner-1", persistence: null })
  store.put(appInstallationsResource, k1.id, undefined, [sampleApp()])
  store.put(builtinAppsMissingResource, k1.id, undefined, null)
  store.put(appInstallationsResource, k2.id, undefined, [sampleApp()])
  store.put(builtinAppsMissingResource, k2.id, undefined, null)

  let k1Installs: Record<string, unknown>[] = [
    { app_id: "com.chariox.todo", request_id: "store-auto-update-old", step: "failed", received_bytes: 0, total_bytes: null, failure: "old_err" },
  ]
  const k2Installs: Record<string, unknown>[] = []
  let pollCount = 0
  let sentRetryReqId = ""
  let resolveSlowK1Install: ((value: Record<string, unknown>) => void) | null = null
  let holdSecondInstall = false

  const navigator = {
    requestKernel: (id: KernelId, req: KernelRequest) => {
      const storeReq = (req as Record<string, unknown>).Store as { action?: string; request_id?: string } | undefined
      if (storeReq?.action === "progress") {
        if (id === k1.id) {
          pollCount += 1
          // First poll after retry only shows the old failed row; second poll shows the new retry failing.
          if (pollCount >= 3 && sentRetryReqId) {
            k1Installs = [
              ...k1Installs.filter(item => item.request_id !== sentRetryReqId),
              { app_id: "com.chariox.todo", request_id: sentRetryReqId, step: "failed", received_bytes: 0, total_bytes: null, failure: "retry_failed" },
            ]
          }
          return Promise.resolve({ Store: { result: { kind: "progress", installs: k1Installs } } })
        }
        return Promise.resolve({ Store: { result: { kind: "progress", installs: k2Installs } } })
      }
      if (storeReq?.action === "install") {
        sentRetryReqId = storeReq.request_id ?? ""
        if (holdSecondInstall) {
          return new Promise<Record<string, unknown>>(resolve => { resolveSlowK1Install = resolve })
        }
        return Promise.resolve({
          Store: {
            result: {
              kind: "install_started",
              operation: {
                request_id: sentRetryReqId,
                phase: "preparing",
                installation_id: "inst-todo",
                generation: "2",
                interaction_id: null,
                failure: null,
              },
            },
          },
        })
      }
      return Promise.resolve({})
    },
    watchKernelResource: () => () => {},
  } as unknown as Navigator

  const root = createRoot(container)
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  const renderFor = (selected: OutlineKernel) => act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: selected, select: () => {} }}>
          <AppsSettings kernels={[k1, k2]} host={undefined} navigator={navigator} openApp={() => {}} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  await renderFor(k1)
  await settle(60)
  const retryBtn = () => container.querySelector<HTMLButtonElement>("[data-action='retry-app-auto-update']")!
  assert.ok(retryBtn())

  // 1. Trigger retry: requestId must start with store-auto-update-; first poll sees only old failed row so button stays Retrying…
  await act(async () => { retryBtn().click() })
  assert.ok(sentRetryReqId.startsWith("store-auto-update-"), `retry requestId must keep store-auto-update- prefix, got ${sentRetryReqId}`)
  await settle(460)
  assert.equal(retryBtn().disabled, true, "must not exit retrying by matching the prior failed store-auto-update-* record")

  // 2. Second poll sees the new retry fail -> button re-enables AND failure stays visible across refresh/reopen.
  await settle(460)
  assert.equal(retryBtn().disabled, false, "exits retrying once matching requestId reaches terminal failure")
  await renderFor(k1)
  await settle(60)
  assert.ok(
    container.querySelector("[data-settings-app-auto-update-failure='inst-todo']"),
    "failed manual retry must remain visible on re-read",
  )

  // 3. Start a slow retry on k1, switch to k2 before k1 answers -> stale k1 response must NOT leak into k2.
  holdSecondInstall = true
  await act(async () => { retryBtn().click() })
  assert.ok(resolveSlowK1Install)
  await renderFor(k2)
  await settle(60)
  assert.ok(!container.querySelector("[data-settings-app-auto-update-failure='inst-todo']"), "k2 has no failure")
  await act(async () => {
    resolveSlowK1Install!({
      Store: {
        result: {
          kind: "install_started",
          operation: {
            request_id: sentRetryReqId,
            phase: "failed",
            installation_id: "inst-todo",
            generation: "2",
            interaction_id: null,
            failure: "stale_k1_failure",
          },
        },
      },
    })
  })
  await settle(60)
  assert.ok(
    !container.querySelector("[data-settings-app-auto-update-failure='inst-todo']"),
    "stale k1 retry failure must never leak into k2 state",
  )
})

test("row 2350: stalled auto-update cancelled by kernel surfaces warning and Try again button", async t => {
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    const storeReq = request.Store as { action?: string } | undefined
    if (storeReq?.action === "progress") {
      return {
        Store: {
          result: {
            kind: "progress",
            installs: [
              {
                app_id: "com.chariox.todo",
                request_id: "store-auto-update-stalled99",
                step: "cancelled",
                received_bytes: 0,
                total_bytes: null,
                failure: null,
              },
            ],
          },
        },
      }
    }
    return {}
  })
  const note = container.querySelector("[data-settings-app-auto-update-failure='inst-todo']")
  assert.ok(note, "stalled/cancelled automatic update surfaces warning in Settings > Apps")
  assert.match(note.textContent ?? "", /Could not update\. v1\.0\.0 keeps working\./)
  const retryBtn = container.querySelector<HTMLButtonElement>("[data-action='retry-app-auto-update']")
  assert.ok(retryBtn && retryBtn.textContent?.trim() === "Try again", "stalled/cancelled automatic update offers Try again button")
})

test("row 2350: failure arriving after initial empty progress response surfaces while Settings stays open", async t => {
  setAutoUpdateFailureWatchIntervalForTest(30)
  t.after(() => { setAutoUpdateFailureWatchIntervalForTest(null) })

  let progressReads = 0
  let installs: Record<string, unknown>[] = []
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    const storeReq = request.Store as { action?: string } | undefined
    if (storeReq?.action === "progress") {
      progressReads += 1
      return { Store: { result: { kind: "progress", installs } } }
    }
    return {}
  })

  assert.ok(progressReads >= 1, "initial progress read executed")
  assert.equal(
    container.querySelector("[data-settings-app-auto-update-failure='inst-todo']"),
    null,
    "no failure shown initially when Store progress is empty",
  )

  // Simulate a background automatic download failure (e.g. digest mismatch) while Settings stays open
  // and app_installations never changes.
  installs = [
    {
      app_id: "com.chariox.todo",
      request_id: "store-auto-update-digest-late",
      step: "failed",
      received_bytes: 0,
      total_bytes: null,
      failure: "store_digest_mismatch",
    },
  ]
  await settle(120)

  const note = container.querySelector("[data-settings-app-auto-update-failure='inst-todo']")
  assert.ok(note, "late failure must surface without remounting Settings > Apps")
  assert.match(note.textContent ?? "", /Could not update\. v1\.0\.0 keeps working\./)
  assert.ok(container.querySelector("[data-action='retry-app-auto-update']"), "Try again button appears live")
})

test("row 3229: an update whose new rights the owner refused is no failed update, and the App stays openable", async t => {
  const { container, opened } = await mountAppsSettings(t, [sampleApp()], async request => {
    if ((request.Store as { action?: string } | undefined)?.action !== "progress") return {}
    return { Store: { result: { kind: "progress", installs: [
      { app_id: "com.chariox.todo", version: "2.0.0", request_id: "store-auto-update-1", step: "cancelled", received_bytes: 0, new_rights: ["Write to your clipboard"] },
    ] } } }
  })
  assert.ok(!container.querySelector("[data-settings-app-auto-update-failure]"))
  assert.doesNotMatch(container.querySelector("[data-settings-installed-app='inst-todo']")?.textContent ?? "", /Could not update|Try again/)
  await act(async () => { container.querySelector<HTMLButtonElement>("[data-action='open-installed-app']")!.click() })
  assert.deepEqual(opened, ["inst-todo"])
})

test("row 3229: an App that needs its update shows the new rights beside Update while the owner is asked", async t => {
  const { container } = await mountAppsSettings(t, [sampleApp({ needsUpdate: true })], async request => {
    if ((request.Store as { action?: string } | undefined)?.action !== "progress") return {}
    return { Store: { result: { kind: "progress", installs: [
      { app_id: "com.chariox.todo", version: "2.0.0", request_id: "store-auto-update-1", step: "awaiting_approval", received_bytes: 0, new_rights: ["Write to your clipboard"] },
    ] } } }
  })
  await settle(60)
  const row = container.querySelector("[data-settings-installed-app='inst-todo']")!
  assert.equal(container.querySelector("[data-new-rights='inst-todo']")?.textContent, "New rights: Write to your clipboard.")
  const update = row.querySelector<HTMLButtonElement>("[data-action='update-installed-app']")
  assert.equal(update?.textContent, "Update")
  assert.equal(update?.disabled, false, "Update is the yes to the open question")
})

test("row 3229: Try again names the new rights in the row, and Update there is the one yes", async t => {
  const asked = { app_id: "com.chariox.todo", version: "1.2.0", request_id: "store-auto-update-retry-asked", received_bytes: 0, new_rights: ["Write to your clipboard"] }
  let installs: Record<string, unknown>[] = [
    { app_id: "com.chariox.todo", version: "1.1.0", request_id: "store-auto-update-1", step: "failed", received_bytes: 0, failure: "app_start_failed" },
  ]
  const sent: { version?: string; request_id: string }[] = []
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    const store = request.Store as { action?: string; version?: string; request_id: string } | undefined
    if (store?.action === "progress") return { Store: { result: { kind: "progress", installs } } }
    if (store?.action !== "install") return {}
    sent.push({ ...(store.version ? { version: store.version } : {}), request_id: store.request_id })
    installs = [{ ...asked, step: sent.length === 1 ? "awaiting_approval" : "installed" }]
    return { Store: { result: { kind: "install_started", operation: {
      request_id: asked.request_id, phase: sent.length === 1 ? "awaiting_approval" : "queued", package_digest: "sha256:new",
      ...(sent.length === 1 ? { interaction_id: "ask-1" } : {}),
    } } } }
  })
  const press = async (action: string) => {
    await act(async () => { container.querySelector<HTMLButtonElement>(`[data-action='${action}']`)!.click() })
    await settle(900)
  }
  assert.ok(!container.querySelector("[data-settings-app-update-asks]"), "nothing asks before the press")
  await press("retry-app-auto-update")
  assert.match(sent[0]!.request_id, /^store-auto-update-retry-/)
  assert.equal(container.querySelector("[data-new-rights='inst-todo']")?.textContent, "New rights: Write to your clipboard.")
  assert.ok(!container.querySelector("[data-settings-app-auto-update-failure]"), "one line, not two")
  const update = container.querySelector<HTMLButtonElement>("[data-action='approve-app-auto-update']")!
  assert.equal(update.textContent, "Update")
  assert.equal(update.disabled, false)
  await press("approve-app-auto-update")
  assert.equal(sent.length, 2)
  assert.equal(sent[1]!.version, "1.2.0", "the yes is for the version whose rights were shown")
  assert.doesNotMatch(sent[1]!.request_id, /^store-auto-update-/)
  assert.ok(!container.querySelector("[data-settings-app-update-asks]"), "done: nothing is left to ask")
})

test("row 3229: a built-in App whose own update failed says so like every App", async t => {
  const { container } = await mountAppsSettings(t, [sampleApp()], async request => {
    if ((request.Store as { action?: string } | undefined)?.action !== "progress") return {}
    return { Store: { result: { kind: "progress", installs: [
      { app_id: "com.chariox.todo", version: "2.0.0", request_id: "builtin-com-chariox-todo-0a1b2c3d", step: "failed", received_bytes: 0, failure: "app_start_failed" },
    ] } } }
  })
  await settle(60)
  assert.match(container.querySelector("[data-settings-app-auto-update-failure]")?.textContent ?? "", /Could not update\. v1\.0\.0 keeps working\./)
})

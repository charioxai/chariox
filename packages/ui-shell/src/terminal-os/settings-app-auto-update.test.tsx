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
import { formatAutoUpdateFailureSentence } from "./data/use-app-auto-update-failures.js"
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

  // One plain sentence (no internal error codes) + Try again button.
  const failureRow = container.querySelector<HTMLElement>("[data-settings-app-auto-update-failure='inst-todo']")
  assert.ok(failureRow, "renders failed automatic update row")
  assert.equal(
    failureRow.querySelector(".settings-accounts-note")?.textContent,
    "Automatic update failed; v1.0.0 is still running.",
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
  assert.equal(formatAutoUpdateFailureSentence(null), "Automatic update failed; the previous version is still running.")
})

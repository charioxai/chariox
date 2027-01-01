// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { KernelRefusal, type KernelId, type KernelLink, type KernelRequest, type Navigator } from "@chariox/terminal-domain"
import { isKernelBegunUpdate } from "@chariox/terminal-domain/app-store"

import { AppViewWindow } from "./app-view-window.js"

const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function appUpdateRefusal() {
  return Object.assign(
    new KernelRefusal("This App needs an update to open on this version of Chariox. Update it from the Store."),
    { code: "app_update_required", retryable: false },
  )
}

function makeAppDetail(overrides: Record<string, unknown> = {}) {
  return {
    app_id: "com.chariox.documents",
    display_name: "Documents",
    summary: "Write and edit documents",
    description: "Write and edit documents",
    category: "Productivity",
    version: "0.2.0",
    publisher: { id: "com.chariox", name: "Chariox", key_id: "prod-1", verified: true },
    runtime_engine: "node",
    icon_data_url: null,
    status: "update_available",
    installation_id: "inst-docs",
    installed_version: "0.1.0",
    generation: "1",
    min_kernel_protocol: 1090,
    required_features: [],
    package_bytes: 1024,
    access_summary: [],
    ...overrides,
  }
}

async function mountWindow(
  t: TestContext,
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
  props: { readonly developer?: boolean; readonly title?: string; readonly appId?: string } = {},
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
  const link = {
    send: <T,>(request: KernelRequest) => send(request as Record<string, unknown>) as Promise<T>,
    status: () => ({ state: "ready", protocol: 1103 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    close: async () => {},
  } as unknown as KernelLink
  const navigator = {
    kernels: {
      get: () => ({ byId: { k1: { id: "k1", name: "phone", machineName: "phone", link: { state: "ready", protocol: 1103 } } } }),
      subscribe: () => () => {},
    },
    openViewLink: () => link,
    requestKernel: (_kernelId: KernelId, request: KernelRequest) => send(request as Record<string, unknown>),
  } as unknown as Navigator

  const root = createRoot(container)
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  await act(async () => {
    root.render(
      <AppViewWindow
        navigator={navigator}
        kernelId={"k1" as KernelId}
        installationId="inst-docs"
        appId={props.appId ?? "com.chariox.documents"}
        title={props.title ?? "Documents"}
        developer={props.developer ?? false}
        focused
      />,
    )
  })
  return { container }
}

test("row 2350: outdated App says it needs an update, offers Update in place, and reopens after Store update finishes", async t => {
  let openAttempts = 0
  let installStarted: Record<string, unknown> | null = null
  let step: "awaiting_approval" | "installed" = "awaiting_approval"

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) {
      return { AppRequestFailed: { code: "unsupported" } }
    }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: installStarted
                ? [{ app_id: "com.chariox.documents", request_id: installStarted.request_id, step, received_bytes: 1024, total_bytes: 1024, failure: null }]
                : [],
            },
          },
        }
      }
      if (store.action === "get") {
        return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      }
      if (store.action === "install") {
        installStarted = store as Record<string, unknown>
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: { request_id: store.request_id, phase: "awaiting_approval", installation_id: "inst-docs", generation: "2", interaction_id: "int-1", failure: null },
            },
          },
        }
      }
    }
    return {}
  })
  await settle(60)

  const failed = container.querySelector("[data-app-view-failed]")
  assert.ok(failed, "placeholder renders failed state")
  assert.equal(failed.getAttribute("data-app-view-failure-kind"), "app-needs-update")
  assert.match(failed.textContent ?? "", /Documents needs an update to open on this version of Chariox\./)
  const updateButton = failed.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')
  assert.ok(updateButton && !updateButton.disabled, "Update button is offered right in the App window")
  assert.equal(updateButton.textContent?.trim(), "Update")

  const attemptsBeforeUpdate = openAttempts
  await act(async () => { updateButton.click() })
  await settle(60)
  assert.ok(installStarted, "clicking Update starts the Store update")
  assert.match(failed.textContent ?? "", /Waiting for your approval to update/)

  // Approve / complete update: poll sees `installed` and retries opening the App automatically.
  step = "installed"
  await settle(1_150)
  assert.ok(openAttempts > attemptsBeforeUpdate, "completed update automatically reopens the App view")
})

test("row 2350: attaches to an already-running Store update without starting a duplicate install", async t => {
  let installCalls = 0
  let openAttempts = 0
  let step: "downloading" | "installed" = "downloading"

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) {
      return { AppRequestFailed: { code: "unsupported" } }
    }
    if ("Store" in request) {
      const store = request.Store as { action?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: [{ app_id: "com.chariox.documents", request_id: "existing-req-1", step, received_bytes: 512, total_bytes: 1024, failure: null }],
            },
          },
        }
      }
      if (store.action === "install") {
        installCalls += 1
      }
    }
    return {}
  })
  await settle(60)
  assert.equal(installCalls, 0, "must not start a duplicate Store install")
  assert.match(container.textContent ?? "", /Downloading update/)

  const attemptsBefore = openAttempts
  step = "installed"
  await settle(550)
  assert.ok(openAttempts > attemptsBefore, "attached update reopens the App once installed")
})

test("row 2350: Store with no fitting version (same version, missing, or unconfigured) explains next step without a dead Update button", async t => {
  for (const scenario of [
    {
      name: "same version installed in Store",
      storeGet: async () => ({ Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail({ status: "installed", version: "0.1.0" }) } } }),
      expectedText: /has no compatible version for this Chariox release yet/,
    },
    {
      name: "App not in Store",
      storeGet: async () => { throw Object.assign(new KernelRefusal("App not found"), { code: "store_app_not_found" }) },
      expectedText: /has no compatible version for this Chariox release yet/,
    },
    {
      name: "Store not configured",
      storeGet: async () => ({ Store: { result: { kind: "not_configured", message: "No Store configured" } } }),
      expectedText: /no Store is set up on this machine/,
    },
  ]) {
    await t.test(scenario.name, async sub => {
      const { container } = await mountWindow(sub, async request => {
        if ("OpenUserAppView" in request) throw appUpdateRefusal()
        if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
        if ("Store" in request) {
          const store = request.Store as { action?: string }
          if (store.action === "progress") return { Store: { result: { kind: "progress", installs: [] } } }
          if (store.action === "get") return scenario.storeGet()
        }
        return {}
      })
      await settle(60)
      assert.match(container.textContent ?? "", /Documents needs an update/)
      assert.match(container.textContent ?? "", scenario.expectedText)
      assert.equal(container.querySelector('button[data-action="update-app-contract"]'), null, "must not show a dead Update button")
      assert.ok(container.querySelector('button[data-action="check-app-update"]'), "shows Check again action")
    })
  }
})

test("row 2350: Store install failing with incompatible contract switches to no-fitting-version; transient GetAppInstallOperation errors do not falsely reopen", async t => {
  let openAttempts = 0
  let opCalls = 0

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) {
      return { AppRequestFailed: { code: "unsupported" } }
    }
    if ("GetAppInstallOperation" in request) {
      opCalls += 1
      if (opCalls === 1) {
        return { AppRequestFailed: { code: "busy" } }
      }
      return {
        AppInstallOperationStatus: {
          operation: { request_id: "req", phase: "failed", failure: "app_install_package_incompatible_contract" },
        },
      }
    }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return { Store: { result: { kind: "progress", installs: [] } } }
      }
      if (store.action === "get") {
        return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      }
      if (store.action === "install") {
        return {
          Store: {
            result: {
              kind: "install_started",
              operation: { request_id: store.request_id, phase: "preparing", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null },
            },
          },
        }
      }
    }
    return {}
  })
  await settle(60)
  const attemptsBefore = openAttempts
  const updateButton = container.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!
  await act(async () => { updateButton.click() })
  await settle(500)
  assert.equal(openAttempts, attemptsBefore, "transient GetAppInstallOperation error must not falsely succeed")
  await settle(1_150)
  assert.equal(openAttempts, attemptsBefore, "incompatible package failure must not reopen")
  assert.match(container.textContent ?? "", /has no compatible version for this Chariox release yet/)
  assert.equal(container.querySelector('button[data-action="update-app-contract"]'), null)
})

test("row 2350: developer channel App hides Store Update and asks for a rebuild", async t => {
  let storeCalled = false
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) throw appUpdateRefusal()
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      if ("Store" in request) storeCalled = true
      return {}
    },
    { developer: true, title: "My Dev App", appId: "com.example.dev" },
  )
  await settle(60)
  assert.equal(storeCalled, false, "developer Apps must not query the Store")
  assert.match(container.textContent ?? "", /My Dev App needs a rebuild/)
  assert.equal(container.querySelector('button[data-action="update-app-contract"]'), null)
  assert.ok(container.querySelector('button[data-action="retry-app-view"]'))
})

test("row 2412: contract update distinguishes older Store package (no-fitting-version) from newer Store package (update Chariox)", async t => {
  for (const scenario of [
    {
      name: "Store package still targets an older App contract",
      failure: "app_install_package_incompatible_contract_app_older",
      expected: /has no compatible version for this Chariox release yet/,
      forbid: /Update Chariox/i,
    },
    {
      name: "Store package targets a newer App contract",
      failure: "app_install_package_incompatible_contract_app_newer",
      expected: /This App needs a newer version of Chariox\. Update Chariox before installing it\./,
      forbid: /has no compatible version for this Chariox release yet/,
    },
  ]) {
    await t.test(scenario.name, async sub => {
      const { container } = await mountWindow(sub, async request => {
        if ("OpenUserAppView" in request) throw appUpdateRefusal()
        if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
        if ("GetAppInstallOperation" in request) {
          return {
            AppInstallOperationStatus: {
              operation: { request_id: "req", phase: "failed", failure: scenario.failure },
            },
          }
        }
        if ("Store" in request) {
          const store = request.Store as { action?: string; request_id?: string }
          if (store.action === "progress") return { Store: { result: { kind: "progress", installs: [] } } }
          if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
          if (store.action === "install") {
            return {
              Store: {
                result: {
                  kind: "install_started",
                  operation: { request_id: store.request_id, phase: "preparing", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null },
                },
              },
            }
          }
        }
        return {}
      })
      await settle(60)
      const updateButton = container.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!
      await act(async () => { updateButton.click() })
      await settle(550)
      const text = container.textContent ?? ""
      assert.match(text, scenario.expected)
      assert.doesNotMatch(text, scenario.forbid)
    })
  }
})

test("row 3229: the open question about new rights shows them in the App's place, and Update there is its answer", async t => {
  let installed: Record<string, unknown> | null = null
  let step: "awaiting_approval" | "starting" = "awaiting_approval"
  const question = () => ({
    app_id: "com.chariox.documents", version: "0.2.0", request_id: "store-contract-update-1", step,
    received_bytes: 1024, total_bytes: 1024, new_rights: ["Write to your clipboard", "Reads data from api.example.com"],
  })
  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) throw appUpdateRefusal()
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string }
      if (store.action === "progress") return { Store: { result: { kind: "progress", installs: [question()] } } }
      if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      if (store.action === "install") {
        installed = store as Record<string, unknown>
        // The kernel goes on with the update it asked about; it needs a moment to take the answer.
        return { Store: { result: { kind: "install_started", operation: { request_id: "store-contract-update-1", phase: "awaiting_approval", installation_id: "inst-docs", generation: "2", interaction_id: "int-1", failure: null } } } }
      }
    }
    return {}
  })
  await settle(60)
  const place = container.querySelector("[data-app-view-failed]")!
  assert.match(place.textContent ?? "", /Documents needs an update to open/)
  assert.equal(place.querySelector("[data-new-rights]")?.textContent, "New rights: Write to your clipboard; Reads data from api.example.com.")
  const update = place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')
  assert.ok(update && !update.disabled, "the same one button answers it here")
  assert.equal(place.querySelectorAll("button").length, 1)

  await act(async () => { update.click() })
  await settle(500)
  assert.equal(installed!.version, "0.2.0")
  assert.equal(place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')?.disabled, true, "answered once, the question does not come back")
  step = "starting"
  await settle(1_100)
  assert.match(place.textContent ?? "", /Starting updated App/)
  assert.equal(place.querySelector("[data-new-rights]"), null)
})

test("row 3229: after Not now the App's place still names the new rights beside Update", async t => {
  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) throw appUpdateRefusal()
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string }
      if (store.action === "progress") {
        return { Store: { result: { kind: "progress", installs: [{
          app_id: "com.chariox.documents", version: makeAppDetail().version, request_id: "store-contract-update-1", step: "cancelled",
          received_bytes: 0, new_rights: ["Write to your clipboard"],
        }] } } }
      }
      if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
    }
    return {}
  })
  await settle(60)
  assert.equal(container.querySelector("[data-new-rights]")?.textContent, "New rights: Write to your clipboard.")
  assert.ok(container.querySelector('button[data-action="update-app-contract"]'))
})

test("row 3229: App update asks when its request list changed and completes on confirmation", async t => {
  let openAttempts = 0
  let installed = false
  let question: { request_id: string; step: "awaiting_approval" | "installed"; new_rights: string[] } | null = null
  const installRequests: string[] = []

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      if (installed) return { UserAppViewOpened: { view: { view_id: "v1" } } }
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: question
                ? [{ app_id: "com.chariox.documents", version: "0.2.0", request_id: question.request_id, step: question.step, received_bytes: 1024, total_bytes: 1024, new_rights: question.new_rights }]
                : [],
            },
          },
        }
      }
      if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      if (store.action === "install") {
        const reqId = String(store.request_id ?? "")
        installRequests.push(reqId)
        if (isKernelBegunUpdate(reqId)) {
          question = { request_id: reqId, step: "awaiting_approval", new_rights: ["Write to your clipboard"] }
          return { Store: { result: { kind: "install_started", operation: { request_id: reqId, phase: "awaiting_approval", installation_id: "inst-docs", generation: "2", interaction_id: "int-update-1", failure: null } } } }
        }
        installed = true
        if (question) question = { ...question, step: "installed" }
        return { Store: { result: { kind: "install_started", operation: { request_id: question?.request_id ?? reqId, phase: "committed", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null } } } }
      }
    }
    return {}
  })
  await settle(60)
  const place = container.querySelector("[data-app-view-failed]")!
  assert.equal(place.querySelector("[data-new-rights]"), null)

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(500)
  assert.equal(installed, false)
  assert.equal(installRequests.length, 1)
  assert.equal(isKernelBegunUpdate(installRequests[0]!), true)
  assert.equal(place.querySelector("[data-new-rights]")?.textContent, "New rights: Write to your clipboard.")
  const approveButton = place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')
  assert.ok(approveButton && !approveButton.disabled)

  const opensBeforeApprove = openAttempts
  await act(async () => { approveButton.click() })
  await settle(60)
  assert.equal(installed, true)
  assert.equal(isKernelBegunUpdate(installRequests[1]!), false)
  assert.ok(openAttempts > opensBeforeApprove)
})

test("row 3229: App update asks after Try again when the Store responds and the request list changed", async t => {
  let storeReachable = false
  let installed = false
  let question: { request_id: string; step: "awaiting_approval" | "installed"; new_rights: string[] } | null = null
  const installRequests: string[] = []

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      if (installed) return { UserAppViewOpened: { view: { view_id: "v1" } } }
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: question
                ? [{ app_id: "com.chariox.documents", version: "0.2.0", request_id: question.request_id, step: question.step, received_bytes: 1024, total_bytes: 1024, new_rights: question.new_rights }]
                : [],
            },
          },
        }
      }
      if (store.action === "get") {
        if (!storeReachable) throw Object.assign(new KernelRefusal("Store unreachable"), { code: "store_unavailable" })
        return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      }
      if (store.action === "install") {
        const reqId = String(store.request_id ?? "")
        installRequests.push(reqId)
        if (isKernelBegunUpdate(reqId)) {
          question = { request_id: reqId, step: "awaiting_approval", new_rights: ["Use this machine's camera"] }
          return { Store: { result: { kind: "install_started", operation: { request_id: reqId, phase: "awaiting_approval", installation_id: "inst-docs", generation: "2", interaction_id: "int-store-1", failure: null } } } }
        }
        installed = true
        if (question) question = { ...question, step: "installed" }
        return { Store: { result: { kind: "install_started", operation: { request_id: question?.request_id ?? reqId, phase: "committed", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null } } } }
      }
    }
    return {}
  })
  await settle(60)
  const place = container.querySelector("[data-app-view-failed]")!
  const retryStore = place.querySelector<HTMLButtonElement>('button[data-action="check-app-update"]')
  assert.ok(retryStore && retryStore.textContent?.trim() === "Try again")

  storeReachable = true
  await act(async () => { retryStore.click() })
  await settle(60)
  assert.equal(place.querySelector("[data-new-rights]"), null)
  const update = place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!
  await act(async () => { update.click() })
  await settle(500)

  assert.equal(installed, false)
  assert.equal(isKernelBegunUpdate(installRequests[0]!), true)
  assert.equal(place.querySelector("[data-new-rights]")?.textContent, "New rights: Use this machine's camera.")

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(60)
  assert.equal(installed, true)
  assert.equal(isKernelBegunUpdate(installRequests[1]!), false)
})

test("row 3229: App update asks after a retry when the request list changed", async t => {
  let attempt = 0
  let installed = false
  let question: { request_id: string; step: "awaiting_approval" | "installed"; new_rights: string[] } | null = null
  const installRequests: string[] = []

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      if (installed) return { UserAppViewOpened: { view: { view_id: "v1" } } }
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: question
                ? [{ app_id: "com.chariox.documents", version: "0.2.0", request_id: question.request_id, step: question.step, received_bytes: 1024, total_bytes: 1024, new_rights: question.new_rights }]
                : [],
            },
          },
        }
      }
      if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      if (store.action === "install") {
        attempt += 1
        const reqId = String(store.request_id ?? "")
        installRequests.push(reqId)
        if (attempt === 1) {
          return { Store: { result: { kind: "install_started", operation: { request_id: reqId, phase: "failed", installation_id: "inst-docs", generation: "1", interaction_id: null, failure: "store_unavailable" } } } }
        }
        if (isKernelBegunUpdate(reqId)) {
          question = { request_id: reqId, step: "awaiting_approval", new_rights: ["Read your contacts"] }
          return { Store: { result: { kind: "install_started", operation: { request_id: reqId, phase: "awaiting_approval", installation_id: "inst-docs", generation: "2", interaction_id: "int-retry-1", failure: null } } } }
        }
        installed = true
        if (question) question = { ...question, step: "installed" }
        return { Store: { result: { kind: "install_started", operation: { request_id: question?.request_id ?? reqId, phase: "committed", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null } } } }
      }
    }
    return {}
  })
  await settle(60)
  const place = container.querySelector("[data-app-view-failed]")!

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(60)
  assert.equal(installed, false)
  assert.equal(place.querySelector("[data-new-rights]"), null)

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(500)
  assert.equal(installed, false)
  assert.equal(isKernelBegunUpdate(installRequests[1]!), true)
  assert.equal(place.querySelector("[data-new-rights]")?.textContent, "New rights: Read your contacts.")

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(60)
  assert.equal(installed, true)
  assert.equal(isKernelBegunUpdate(installRequests[2]!), false)
})

test("row 3229: App update installs directly when its request list did not grow", async t => {
  let openAttempts = 0
  let installed = false
  let step: "starting" | "installed" = "starting"
  const installRequests: string[] = []

  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      if (installed) return { UserAppViewOpened: { view: { view_id: "v1" } } }
      throw appUpdateRefusal()
    }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    if ("Store" in request) {
      const store = request.Store as { action?: string; request_id?: string }
      if (store.action === "progress") {
        return {
          Store: {
            result: {
              kind: "progress",
              installs: installRequests.length > 0
                ? [{ app_id: "com.chariox.documents", version: "0.2.0", request_id: installRequests[0], step, received_bytes: 1024, total_bytes: 1024, new_rights: [] }]
                : [],
            },
          },
        }
      }
      if (store.action === "get") return { Store: { result: { kind: "app", store_url: "https://store.example", app: makeAppDetail() } } }
      if (store.action === "install") {
        const reqId = String(store.request_id ?? "")
        installRequests.push(reqId)
        return { Store: { result: { kind: "install_started", operation: { request_id: reqId, phase: "starting", installation_id: "inst-docs", generation: "2", interaction_id: null, failure: null } } } }
      }
    }
    return {}
  })
  await settle(60)
  const place = container.querySelector("[data-app-view-failed]")!
  const opensBefore = openAttempts

  await act(async () => { place.querySelector<HTMLButtonElement>('button[data-action="update-app-contract"]')!.click() })
  await settle(60)
  assert.equal(installRequests.length, 1)
  assert.equal(isKernelBegunUpdate(installRequests[0]!), true)
  assert.equal(place.querySelector("[data-new-rights]"), null)

  installed = true
  step = "installed"
  await settle(500)
  assert.equal(installRequests.length, 1)
  assert.ok(openAttempts > opensBefore)
})

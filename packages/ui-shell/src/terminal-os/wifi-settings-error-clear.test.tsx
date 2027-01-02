// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { WifiState } from "@chariox/kernel-client/device"
import {
  createDataStore,
  decodeWindowResources,
  deviceWifiResource,
  type KernelId,
  type KernelRequest,
  type Navigator,
} from "@chariox/terminal-domain"

import { DataProvider } from "./data/data-context.js"
import { captureUiErrors } from "./test-ui-errors.js"
import { WifiSettingsPage } from "./wifi-settings.js"

await decodeWindowResources()

const flush = () => act(async () => { await new Promise(done => setTimeout(done, 20)) })
const KID = "kernel-phone-1" as KernelId

function harness(
  initial: WifiState,
  onRequest: (request: KernelRequest) => Promise<unknown>,
) {
  const store = createDataStore({ principal: "user-1", persistence: null })
  store.put(deviceWifiResource, KID, undefined, initial)
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: (_id: KernelId, request: KernelRequest) => onRequest(request),
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  const render = () => act(async () => {
    root.render(
      <DataProvider store={store}>
        <WifiSettingsPage
          navigator={navigator}
          kernelId={KID}
          kernelName="Phone"
          availability={{ state: "available", service: "NetworkManager" }}
          refreshAreas={async () => {}}
          active
          openVault={() => {}}
        />
      </DataProvider>,
    )
  })
  const pushWifi = (next: WifiState) => act(async () => {
    store.put(deviceWifiResource, KID, undefined, next)
  })
  const cleanup = async () => {
    await act(async () => { root.unmount() })
    host.remove()
  }
  return { host, render, pushWifi, cleanup }
}

test("row 2240: stale wrong-password notice clears as soon as the network connects", async t => {
  captureUiErrors(t)
  const disconnected: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 57, security: "password", connected: false, saved: true },
      { ssid: "Cafe", strength: 45, security: "open", connected: false, saved: false },
    ],
  }
  const h = harness(disconnected, async () => {
    throw new Error("Wrong password for Home. Try again. (code=wifi_password_wrong retryable=false)")
  })
  try {
    await h.render()
    const joinBtn = h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Home"] [data-action="wifi-join"]')
    assert.ok(joinBtn, "Home row button must exist")
    await act(async () => { joinBtn.click() })
    await flush()
    const notice = h.host.querySelector("[data-wifi-action-error]")
    assert.ok(notice, "wrong-password notice must appear after failed join")
    assert.match(notice.textContent ?? "", /Wrong password for Home/)

    // Phone reconnects to Home on its own (e.g. chariox-link-watch recovers on 2.4 GHz).
    await h.pushWifi({
      enabled: true,
      radio_available: true,
      networks: [
        { ssid: "Home", strength: 57, security: "password", connected: true, saved: true },
        { ssid: "Cafe", strength: 45, security: "open", connected: false, saved: false },
      ],
    })
    await flush()
    assert.equal(
      h.host.querySelector("[data-wifi-action-error]")?.textContent ?? null,
      null,
      "stale wrong-password notice must disappear as soon as Home is connected",
    )
  } finally {
    await h.cleanup()
  }
})

test("row 2240: wrong-password notice for another network stays while already connected, then clears when that network connects", async t => {
  captureUiErrors(t)
  const onHome: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 80, security: "password", connected: true, saved: true },
      { ssid: "Neighbour", strength: 60, security: "password", connected: false, saved: true },
    ],
  }
  const h = harness(onHome, async () => {
    throw new Error("Wrong password for Neighbour. Try again. (code=wifi_password_wrong retryable=false)")
  })
  try {
    await h.render()
    const joinBtn = h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Neighbour"] [data-action="wifi-join"]')
    assert.ok(joinBtn, "Neighbour row button must exist")
    await act(async () => { joinBtn.click() })
    await flush()
    assert.ok(
      h.host.querySelector("[data-wifi-action-error]"),
      "notice for Neighbour must stay visible while still connected to Home",
    )

    // Once Neighbour connects, the notice clears.
    await h.pushWifi({
      enabled: true,
      radio_available: true,
      networks: [
        { ssid: "Neighbour", strength: 60, security: "password", connected: true, saved: true },
        { ssid: "Home", strength: 80, security: "password", connected: false, saved: true },
      ],
    })
    await flush()
    assert.equal(h.host.querySelector("[data-wifi-action-error]")?.textContent ?? null, null)
  } finally {
    await h.cleanup()
  }
})

test("row 2240: stale join notice clears when connecting to another network or turning Wi-Fi off", async t => {
  captureUiErrors(t)
  const disconnected: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 57, security: "password", connected: false, saved: true },
      { ssid: "Cafe", strength: 45, security: "open", connected: false, saved: false },
    ],
  }
  const h = harness(disconnected, async () => {
    throw new Error("Wrong password for Home. Try again. (code=wifi_password_wrong retryable=false)")
  })
  try {
    await h.render()
    const joinBtn = h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Home"] [data-action="wifi-join"]')
    assert.ok(joinBtn)
    await act(async () => { joinBtn.click() })
    await flush()
    assert.ok(h.host.querySelector("[data-wifi-action-error]"))

    // Connecting to Cafe clears the stale Home error from when the phone was disconnected.
    await h.pushWifi({
      enabled: true,
      radio_available: true,
      networks: [
        { ssid: "Cafe", strength: 45, security: "open", connected: true, saved: false },
        { ssid: "Home", strength: 57, security: "password", connected: false, saved: true },
      ],
    })
    await flush()
    assert.equal(h.host.querySelector("[data-wifi-action-error]")?.textContent ?? null, null)

    // Trigger again and switch Wi-Fi off -> clears as well.
    await h.pushWifi(disconnected)
    await flush()
    await act(async () => { h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Home"] [data-action="wifi-join"]')!.click() })
    await flush()
    assert.ok(h.host.querySelector("[data-wifi-action-error]"))
    await h.pushWifi({ enabled: false, radio_available: true, networks: [] })
    await flush()
    assert.equal(h.host.querySelector("[data-wifi-action-error]")?.textContent ?? null, null)
  } finally {
    await h.cleanup()
  }
})

test("row 2240: failed forget stays visible while already connected", async t => {
  captureUiErrors(t)
  const onHome: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 80, security: "password", connected: true, saved: true },
      { ssid: "Neighbour", strength: 60, security: "password", connected: false, saved: true },
    ],
  }
  const h = harness(onHome, async () => {
    throw new Error("Could not forget Neighbour. (code=wifi_refused retryable=false)")
  })
  try {
    await h.render()
    const detailsBtn = h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Neighbour"] [data-action="wifi-details"]')
    assert.ok(detailsBtn, "Neighbour details button must exist")
    await act(async () => { detailsBtn.click() })
    await flush()
    const forgetBtn = document.querySelector<HTMLButtonElement>('[data-action="wifi-forget"]')
    assert.ok(forgetBtn, "Forget button must exist")
    await act(async () => { forgetBtn.click() })
    await flush()
    const confirmBtn = document.querySelector<HTMLButtonElement>('[data-action="wifi-confirm-forget"]')
    assert.ok(confirmBtn, "Confirm forget button must exist")
    await act(async () => { confirmBtn.click() })
    await flush()
    const notice = h.host.querySelector("[data-wifi-action-error]")?.textContent ?? null
    assert.match(notice ?? "", /Could not forget Neighbour/, "forget error must not disappear while connected to Home")
  } finally {
    await h.cleanup()
  }
})

test("row 2240: failed switch from Home to Neighbour keeps wrong-password notice after Home reconnects", async t => {
  captureUiErrors(t)
  const onHome: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 80, security: "password", connected: true, saved: true },
      { ssid: "Neighbour", strength: 60, security: "password", connected: false, saved: true },
    ],
  }
  const disconnected: WifiState = {
    enabled: true,
    radio_available: true,
    networks: [
      { ssid: "Home", strength: 80, security: "password", connected: false, saved: true },
      { ssid: "Neighbour", strength: 60, security: "password", connected: false, saved: true },
    ],
  }
  let push: ((next: WifiState) => Promise<void>) | null = null
  const h = harness(onHome, async () => {
    // NetworkManager drops Home while attempting Neighbour, then rejects Neighbour.
    await push!(disconnected)
    throw new Error("Wrong password for Neighbour. Try again. (code=wifi_password_wrong retryable=false)")
  })
  push = h.pushWifi
  try {
    await h.render()
    const joinBtn = h.host.querySelector<HTMLButtonElement>('[data-wifi-network="Neighbour"] [data-action="wifi-join"]')
    assert.ok(joinBtn, "Neighbour row button must exist")
    await act(async () => { joinBtn.click() })
    await flush()
    assert.match(
      h.host.querySelector("[data-wifi-action-error]")?.textContent ?? "",
      /Wrong password for Neighbour/,
    )

    // Kernel restores the previous network (Home); the Neighbour wrong-password notice must remain.
    await h.pushWifi(onHome)
    await flush()
    assert.match(
      h.host.querySelector("[data-wifi-action-error]")?.textContent ?? "",
      /Wrong password for Neighbour/,
      "reconnecting to the previous network Home must not erase the error for Neighbour",
    )
  } finally {
    await h.cleanup()
  }
})

function coldHarness(
  availability: { readonly state: "available"; readonly service: string } | { readonly state: "absent"; readonly reason: string } | null,
  onRequest: (request: KernelRequest) => Promise<unknown>,
) {
  const store = createDataStore({ principal: "user-1", persistence: null })
  const calls: KernelRequest[] = []
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: (_id: KernelId, request: KernelRequest) => {
      calls.push(request)
      return onRequest(request)
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  const render = (active = true) => act(async () => {
    root.render(
      <DataProvider store={store}>
        <WifiSettingsPage
          navigator={navigator}
          kernelId={KID}
          kernelName="Studio"
          availability={availability}
          refreshAreas={async () => {}}
          active={active}
          openVault={() => {}}
        />
      </DataProvider>,
    )
  })
  const cleanup = async () => {
    await act(async () => { root.unmount() })
    host.remove()
  }
  return { host, calls, render, cleanup }
}

test("row 1600: cold Wi-Fi panel on a machine with NetworkManager but no Wi-Fi radio resolves wifi_absent into one plain line instead of loading forever", async t => {
  captureUiErrors(t)
  const h = coldHarness({ state: "available", service: "NetworkManager" }, async () => {
    throw new Error("This machine has no Wi-Fi adapter. (code=wifi_absent retryable=false)")
  })
  try {
    await h.render()
    await flush()
    assert.equal(h.calls.length, 1, "cold Wi-Fi panel must ask for wifi status once")
    const absent = h.host.querySelector("[data-wifi-absent='true']")
    assert.ok(absent, "must render plain wifi-absent row instead of staying on loading mark")
    assert.match(absent.textContent ?? "", /This machine has no Wi-Fi adapter\./)
    assert.equal(h.host.querySelector(".loading-mark"), null, "must not stay stuck on loading mark")
    assert.equal(h.host.querySelector("[data-wifi-read-error]"), null, "wifi_absent is not a transient read error")
  } finally {
    await h.cleanup()
  }
})

test("row 1600: cold Wi-Fi panel with Wi-Fi switched off shows Off state cleanly without error", async t => {
  captureUiErrors(t)
  const h = coldHarness({ state: "available", service: "NetworkManager" }, async () => ({
    Device: {
      result: {
        op: "wifi",
        wifi: { enabled: false, radio_available: true, networks: [] },
      },
    },
  }))
  try {
    await h.render()
    await flush()
    assert.equal(h.host.querySelector("[data-wifi-absent]"), null)
    assert.equal(h.host.querySelector("[data-wifi-read-error]"), null)
    assert.equal(h.host.querySelector(".loading-mark"), null)
    assert.match(h.host.textContent ?? "", /Off/)
  } finally {
    await h.cleanup()
  }
})

test("row 1600: Wi-Fi panel without NetworkManager shows unavailable line without querying wifi.status", async t => {
  captureUiErrors(t)
  const h = coldHarness({ state: "absent", reason: "NetworkManager is not running." }, async () => {
    throw new Error("unexpected request")
  })
  try {
    await h.render()
    await flush()
    assert.equal(h.calls.length, 0, "absent network area must not query wifi.status")
    const unavailable = h.host.querySelector("[data-wifi-unavailable]")
    assert.ok(unavailable, "must render area-unavailable row")
    assert.match(unavailable.textContent ?? "", /Wi-Fi isn't available on this machine\./)
    assert.ok(unavailable.querySelector("[data-action='wifi-area-retry']"))
  } finally {
    await h.cleanup()
  }
})

test("row 1600: cold Wi-Fi panel when machine is offline shows Couldn't load with working Try again", async t => {
  captureUiErrors(t)
  let attempt = 0
  const h = coldHarness({ state: "available", service: "NetworkManager" }, async () => {
    attempt += 1
    if (attempt === 1) throw new Error("Machine is offline. (code=kernel_offline retryable=true)")
    return {
      Device: {
        result: {
          op: "wifi",
          wifi: { enabled: true, radio_available: true, networks: [] },
        },
      },
    }
  })
  try {
    await h.render()
    await flush()
    const readError = h.host.querySelector("[data-wifi-read-error]")
    assert.ok(readError, "offline machine must surface Couldn't load Wi-Fi settings instead of loading forever")
    assert.match(readError.textContent ?? "", /Couldn’t load Wi-Fi settings\./)
    const retry = readError.querySelector<HTMLButtonElement>("[data-action='wifi-refresh']")
    assert.ok(retry, "Try again button must be present")
    await act(async () => { retry.click() })
    await flush()
    assert.equal(h.host.querySelector("[data-wifi-read-error]"), null, "Try again recovers when machine comes back")
    assert.match(h.host.textContent ?? "", /On/)
  } finally {
    await h.cleanup()
  }
})

test("row 1600: losing window focus keeps resolved wifi_absent state instead of reverting to loading spinner", async t => {
  captureUiErrors(t)
  const h = coldHarness({ state: "available", service: "NetworkManager" }, async () => {
    throw new Error("This machine has no Wi-Fi adapter. (code=wifi_absent retryable=false)")
  })
  try {
    await h.render(true)
    await flush()
    assert.ok(h.host.querySelector("[data-wifi-absent='true']"), "resolves wifi_absent while focused")
    assert.equal(h.host.querySelector(".loading-mark"), null)

    // Another desktop window (e.g. Vault) takes focus while Settings > Wi-Fi stays visible.
    await h.render(false)
    await flush()
    const absentWhileUnfocused = h.host.querySelector("[data-wifi-absent='true']")
    assert.ok(absentWhileUnfocused, "must keep wifi_absent state when active becomes false")
    assert.match(absentWhileUnfocused.textContent ?? "", /This machine has no Wi-Fi adapter\./)
    assert.equal(h.host.querySelector(".loading-mark"), null, "must not revert to loading spinner when unfocused")
  } finally {
    await h.cleanup()
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import type { WifiNetwork, WifiState } from "@chariox/kernel-client/device"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { decodeWindowResources, deviceWifiResource } from "../data/window-resources.js"
import { deviceAreasOf, deviceAreasResource } from "./device-feeds.js"
import {
  deviceMinimumProtocolVersion,
  deviceRefusal,
  kernelSupportsDevice,
  mergeWifiNetworksInOrder,
  startKernelDevice,
  wifiStateOf,
} from "./kernel-device.js"

await decodeWindowResources()

const phoneId = "phone-1" as KernelId

const kernel = (connectivity: OutlineKernel["connectivity"]): OutlineKernel => ({
  id: phoneId,
  name: "OnePlus 6",
  machineName: "oneplus6",
  lastSeenAt: 1,
  connectivity,
  connectivityLabel: connectivity.state,
  machinePresence: "online",
  availability: { machineUp: true, shown: true, listed: true },
  roomList: { state: "ready" },
  unreadAgentCount: 0,
  projects: [],
})

const sampleWifi: WifiState = {
  enabled: true,
  radio_available: true,
  networks: [
    { ssid: "Home", strength: 92, security: "password", connected: true, saved: true },
    { ssid: "Cafe", strength: 64, security: "open", connected: false, saved: false },
    { ssid: "Office", strength: 51, security: "enterprise", connected: false, saved: false },
  ],
}

test("kernelSupportsDevice gates on connected protocol >= 1040", () => {
  assert.equal(deviceMinimumProtocolVersion, 1040)
  assert.equal(kernelSupportsDevice(kernel({ state: "connected", protocol: 1039 })), false)
  assert.equal(kernelSupportsDevice(kernel({ state: "connected", protocol: 1040 })), true)
  assert.equal(kernelSupportsDevice(kernel({ state: "connected", protocol: 1041 })), true)
  assert.equal(kernelSupportsDevice(kernel({ state: "offline" })), false)
  assert.equal(kernelSupportsDevice(kernel({ state: "connected", protocol: null })), false)
})

test("startKernelDevice sends exact o#2103 wire requests and parses replies strictly", async () => {
  const sent: KernelRequest[] = []
  const client = startKernelDevice(async (_id, request) => {
    sent.push(request)
    const command = (request.Device as { command: { op: string } }).command
    if (command.op === "areas") {
      return {
        Device: {
          result: {
            op: "areas",
            areas: [
              { area: "network", availability: { state: "available", service: "NetworkManager" } },
              { area: "power", availability: { state: "absent", reason: "No battery." } },
              { area: "future_area", availability: { state: "available", service: "Future" } },
            ],
          },
        },
      }
    }
    return { Device: { result: { op: "wifi", wifi: sampleWifi } } }
  })

  const areas = await client.areas(phoneId)
  assert.deepEqual(areas, [
    { area: "network", availability: { state: "available", service: "NetworkManager" } },
    { area: "power", availability: { state: "absent", reason: "No battery." } },
  ])
  assert.deepEqual(await client.wifi.status(phoneId), sampleWifi)
  assert.deepEqual(await client.wifi.setEnabled(phoneId, false), sampleWifi)
  assert.deepEqual(await client.wifi.scan(phoneId), sampleWifi)
  assert.deepEqual(await client.wifi.connect(phoneId, "Home"), sampleWifi)
  assert.deepEqual(await client.wifi.connect(phoneId, "Neighbour", { password_ref: "home-wifi" }), sampleWifi)
  assert.deepEqual(await client.wifi.connect(phoneId, "Neighbour", { request_password: true }), sampleWifi)
  assert.deepEqual(await client.wifi.forget(phoneId, "Home"), sampleWifi)

  assert.deepEqual(sent, [
    { Device: { command: { op: "areas" } } },
    { Device: { command: { op: "wifi", action: "status" } } },
    { Device: { command: { op: "wifi", action: "set_enabled", enabled: false } } },
    { Device: { command: { op: "wifi", action: "scan" } } },
    { Device: { command: { op: "wifi", action: "connect", ssid: "Home" } } },
    { Device: { command: { op: "wifi", action: "connect", ssid: "Neighbour", password_ref: "home-wifi" } } },
    { Device: { command: { op: "wifi", action: "connect", ssid: "Neighbour", request_password: true } } },
    { Device: { command: { op: "wifi", action: "forget", ssid: "Home" } } },
  ])
})

test("startKernelDevice rejects malformed or mismatched kernel replies", async () => {
  const broken = startKernelDevice(async () => ({ Device: { result: { op: "wifi", wifi: { enabled: true } } } }))
  await assert.rejects(() => broken.wifi.status(phoneId), /did not answer the wifi request/)
  assert.equal(wifiStateOf({ enabled: true, radio_available: true, networks: [{ ssid: "X", strength: 101, security: "open", connected: false, saved: false }] }), undefined)
  assert.equal(deviceAreasOf([]), undefined)
})

test("device.areas and device.wifi resources use o#2110 kernel-feed envelopes with zero polling", () => {
  assert.equal(deviceAreasResource.revision, "kernel-feed")
  assert.equal(deviceAreasResource.feed, "device_areas")
  assert.equal(deviceAreasResource.cache, "persist")
  assert.equal(deviceWifiResource.revision, "kernel-feed")
  assert.equal(deviceWifiResource.feed, "device_area")
  assert.equal(deviceWifiResource.cache, "memory")

  const areas = deviceAreasResource.sanitize({
    result: {
      op: "areas",
      areas: [{ area: "network", availability: { state: "available", service: "NetworkManager" } }],
    },
  })
  assert.deepEqual(areas, [{ area: "network", availability: { state: "available", service: "NetworkManager" } }])

  const wifi = deviceWifiResource.sanitize({ result: { op: "wifi", wifi: sampleWifi } })
  assert.deepEqual(wifi, sampleWifi)
})

test("deviceRefusal extracts kernel error code and plain message", () => {
  const wrong = deviceRefusal(
    new Error("Home rejected that password. Check it and try again. (code=wifi_password_wrong retryable=false)"),
    "Could not join Home.",
  )
  assert.equal(wrong.code, "wifi_password_wrong")
  assert.match(wrong.text, /Home rejected that password/)
  assert.doesNotMatch(wrong.text, /code=/)

  const unknown = deviceRefusal(new Error("transport closed"), "Could not scan for Wi-Fi networks.")
  assert.equal(unknown.code, null)
  assert.equal(unknown.text, "Could not scan for Wi-Fi networks.")
})

test("mergeWifiNetworksInOrder keeps connected first and preserves visible order across signal updates", () => {
  const initial: readonly WifiNetwork[] = [
    { ssid: "Home", strength: 90, security: "password", connected: true, saved: true },
    { ssid: "Beta", strength: 75, security: "password", connected: false, saved: false },
    { ssid: "Alpha", strength: 50, security: "open", connected: false, saved: true },
  ]
  const nextReport: readonly WifiNetwork[] = [
    { ssid: "Home", strength: 84, security: "password", connected: true, saved: true },
    { ssid: "Alpha", strength: 88, security: "open", connected: false, saved: true },
    { ssid: "Gamma", strength: 82, security: "password", connected: false, saved: false },
    { ssid: "Beta", strength: 40, security: "password", connected: false, saved: false },
  ]
  const merged = mergeWifiNetworksInOrder(initial.map(n => n.ssid), nextReport)
  assert.deepEqual(merged.map(n => n.ssid), ["Home", "Beta", "Alpha", "Gamma"])
  assert.equal(merged[1]!.strength, 40)
  assert.equal(merged[2]!.strength, 88)

  // Switching active connection moves the newly connected network to the top cleanly.
  const switched = mergeWifiNetworksInOrder(
    merged.map(n => n.ssid),
    merged.map(n => ({ ...n, connected: n.ssid === "Alpha" })),
  )
  assert.deepEqual(switched.map(n => n.ssid), ["Alpha", "Home", "Beta", "Gamma"])
})

const ossSnapshotPath = process.env.CHARIOX_OSS_ROOT
  ? join(process.env.CHARIOX_OSS_ROOT, "apps/kernel/base/src/local/api/tests/protocol_shapes/device-1040.json")
  : null

test("OSS device-1040.json wire contract matches Wi-Fi requests, replies, and feed snapshots", { skip: !ossSnapshotPath || !existsSync(ossSnapshotPath) }, async () => {
  const snapshot = JSON.parse(readFileSync(ossSnapshotPath!, "utf8")) as Record<string, Record<string, unknown>>
  const sent: KernelRequest[] = []
  const client = startKernelDevice(async (_id, request) => {
    sent.push(request)
    const op = (request.Device as { command: { op: string } }).command.op
    return op === "areas" ? snapshot.areas! : snapshot.wifi_state!
  })
  await client.areas(phoneId)
  await client.wifi.status(phoneId)
  await client.wifi.setEnabled(phoneId, true)
  await client.wifi.scan(phoneId)
  await client.wifi.connect(phoneId, "Home")
  await client.wifi.connect(phoneId, "Neighbour", { password_ref: "home-wifi" })
  await client.wifi.forget(phoneId, "Home")
  await client.wifi.connect(phoneId, "Neighbour", { password_ref: "home-wifi" }, "80f11b43-0a0a-4f4f-ab78-70844be9bab9")

  assert.deepEqual(sent[0], snapshot.areas_request)
  assert.deepEqual(sent[1], snapshot.wifi_status_request)
  assert.deepEqual(sent[2], snapshot.wifi_set_enabled_request)
  assert.deepEqual(sent[3], snapshot.wifi_scan_request)
  assert.deepEqual(sent[4], snapshot.wifi_connect_request)
  assert.deepEqual(sent[5], snapshot.wifi_connect_password_request)
  assert.deepEqual(sent[6], snapshot.wifi_forget_request)
  assert.deepEqual(sent[7], snapshot.wifi_connect_selection_request)

  const areasEvent = snapshot.device_areas_changed_event as { body: { snapshot: { data: unknown } } }
  assert.ok(deviceAreasResource.sanitize(areasEvent.body.snapshot.data))
})

test("Wi-Fi corrects only the chosen entry and refuses inline passwords and invalid choices before sending", async () => {
  const sent: KernelRequest[] = []
  const device = startKernelDevice(async (_id, request) => {
    sent.push(request)
    return { Device: { result: { op: "wifi", wifi: sampleWifi } } }
  })
  // Exercise invalid callers at the JavaScript boundary as well as the typed client.
  for (const invalid of [
    "inline", { password: "inline" }, { password_ref: "" }, { password_ref: " ", request_password: true },
    { password_ref: "id", request_password: false }, { password_ref: "id", request_password: true, password: "inline" },
    { request_password: true, password: "inline" },
  ]) {
    await assert.rejects(() => device.wifi.connect(phoneId, "Home", invalid as never), /Vault entry/)
  }
  assert.equal(sent.length, 0)
  await device.wifi.connect(phoneId, "Home", { password_ref: "id", request_password: true })
  assert.deepEqual(sent, [{ Device: { command: {
    op: "wifi", action: "connect", ssid: "Home", password_ref: "id", request_password: true,
  } } }])
})

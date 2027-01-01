// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"

import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { OutlineKernel } from "../navigator/outline.js"
import {
  deviceMinimumProtocolVersion,
  deviceRefusal,
  hasAvailablePhoneSettings,
  isDefaultInputMuted,
  kernelSupportsDevice,
  readDefaultInputMuted,
  soundStateOf,
  startKernelDevice,
  unmuteDefaultInput,
} from "./kernel-device.js"
import { deviceAreasResource, deviceCameraResource, deviceLocationResource } from "./device-feeds.js"
import {
  decodeWindowResources, deviceAirplaneResource, deviceBluetoothResource, deviceDisplayResource, deviceMobileResource, deviceNotificationsResource,
  devicePowerResource, deviceSoundResource, deviceWifiResource,
} from "../data/window-resources.js"

await decodeWindowResources()
const deviceResources = [
  deviceAirplaneResource, deviceNotificationsResource, deviceAreasResource, deviceWifiResource, deviceBluetoothResource, deviceMobileResource,
  deviceSoundResource, deviceDisplayResource, devicePowerResource, deviceCameraResource, deviceLocationResource,
] as const

const kernelId = "kernel-phone-1" as KernelId

function fakeKernel(protocol: number | undefined, connected = true): OutlineKernel {
  return {
    id: kernelId,
    name: "OnePlus 6",
    shared: false,
    connectivity: connected ? { state: "connected", ...(protocol !== undefined ? { protocol } : {}) } : { state: "offline" },
    projects: [],
  } as unknown as OutlineKernel
}

test("kernelSupportsDevice gates on connected protocol >= 1040", () => {
  assert.equal(deviceMinimumProtocolVersion, 1040)
  assert.equal(kernelSupportsDevice(fakeKernel(1039, true)), false)
  assert.equal(kernelSupportsDevice(fakeKernel(1040, false)), false)
  assert.equal(kernelSupportsDevice(fakeKernel(undefined, true)), false)
  assert.equal(kernelSupportsDevice(fakeKernel(1040, true)), true)
  assert.equal(kernelSupportsDevice(fakeKernel(1041, true)), true)
})

test("all Phone Settings device resources use kernel-feed (zero polling)", () => {
  assert.equal(deviceResources.length, 11)
  for (const resource of deviceResources) {
    assert.equal(resource.revision, "kernel-feed", `${resource.name} must use kernel-feed`)
    assert.ok(resource.feed === "device_areas" || resource.feed === "device_area", `${resource.name} feed`)
  }
  assert.equal(hasAvailablePhoneSettings([{ area: "network", availability: { state: "absent", reason: "No NM" } }]), false)
  assert.equal(hasAvailablePhoneSettings([{ area: "network", availability: { state: "available", service: "NetworkManager" } }]), true)
})

test("device resources unpack live o#2110 kernel_resource_changed snapshot envelopes and stored shapes", () => {
  const areasFeed = {
    result: {
      op: "areas",
      areas: [
        { area: "network", availability: { state: "available", service: "NetworkManager" } },
        { area: "power", availability: { state: "available", service: "UPower" } },
        { area: "future_area", availability: { state: "available", service: "Future" } },
      ],
    },
  }
  const parsedAreas = deviceAreasResource.sanitize(areasFeed)
  assert.deepEqual(parsedAreas, [
    { area: "network", availability: { state: "available", service: "NetworkManager" } },
    { area: "power", availability: { state: "available", service: "UPower" } },
  ])
  assert.deepEqual(deviceAreasResource.sanitize(parsedAreas), parsedAreas)

  const powerFeed = {
    result: {
      op: "power",
      power: { battery_percent: 98, state: "full", on_external_power: true, warning: "none" },
    },
  }
  const parsedPower = devicePowerResource.sanitize(powerFeed)
  assert.deepEqual(parsedPower, { battery_percent: 98, state: "full", on_external_power: true, warning: "none" })
  assert.deepEqual(devicePowerResource.sanitize(parsedPower), parsedPower)

  assert.deepEqual(
    deviceWifiResource.sanitize({
      result: { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [{ ssid: "Home", strength: 88, security: "password", connected: true, saved: true }] } },
    }),
    { enabled: true, radio_available: true, networks: [{ ssid: "Home", strength: 88, security: "password", connected: true, saved: true }] },
  )
  assert.deepEqual(
    deviceBluetoothResource.sanitize({
      result: { op: "bluetooth", bluetooth: { enabled: true, discovering: true, devices: [{ address: "AA:00:00:00:00:03", name: "Buds", kind: "audio", paired: true, connected: false, battery_percent: 65 }] } },
    }),
    { enabled: true, discovering: true, devices: [{ address: "AA:00:00:00:00:03", name: "Buds", kind: "audio", paired: true, connected: false, battery_percent: 65 }] },
  )
  assert.deepEqual(
    deviceMobileResource.sanitize({
      result: { op: "mobile", mobile: { sim: { state: "pin_required", retries_left: 3 }, registration: "none", signal_percent: 0, data_enabled: false, data_connected: false, data_roaming_allowed: false } },
    }),
    { sim: { state: "pin_required", retries_left: 3 }, registration: "none", signal_percent: 0, data_enabled: false, data_connected: false, data_roaming_allowed: false },
  )
  assert.deepEqual(
    deviceSoundResource.sanitize({
      result: { op: "sound", sound: { outputs: [{ id: 46, name: "Speaker", default: true, volume_percent: 40, muted: false }], inputs: [] } },
    }),
    { outputs: [{ id: 46, name: "Speaker", default: true, volume_percent: 40, muted: false }], inputs: [] },
  )
  assert.deepEqual(
    deviceDisplayResource.sanitize({ result: { op: "display", display: { brightness_percent: 50 } } }),
    { brightness_percent: 50 },
  )
})

test("startKernelDevice sends exact wire shapes and rejects malformed replies", async () => {
  const sent: KernelRequest[] = []
  let nextReply: Record<string, unknown> = {}
  const device = startKernelDevice(async (_id, request) => {
    sent.push(request)
    return nextReply
  })

  nextReply = { Device: { result: { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [] } } } }
  const wifi = await device.wifi.connect(kernelId, "Neighbour", { password_ref: "home-wifi" })
  assert.equal(wifi.enabled, true)
  assert.deepEqual(sent.at(-1), { Device: { command: { op: "wifi", action: "connect", ssid: "Neighbour", password_ref: "home-wifi" } } })

  nextReply = { Device: { result: { op: "mobile", mobile: { sim: { state: "ready" }, operator: "Vodafone.de", registration: "home", access_technology: "4g", signal_percent: 70, data_enabled: true, data_connected: true, data_roaming_allowed: false } } } }
  const mobile = await device.mobile.unlockSim(kernelId, "1234")
  assert.equal(mobile.sim.state, "ready")
  assert.deepEqual(sent.at(-1), { Device: { command: { op: "mobile", action: "unlock_sim", pin: "1234" } } })

  const unlockedPuk = await device.mobile.unlockSimPuk(kernelId, "87654321", "2468")
  assert.equal(unlockedPuk.sim.state, "ready")
  assert.deepEqual(sent.at(-1), { Device: { command: { op: "mobile", action: "unlock_sim_puk", puk: "87654321", new_pin: "2468" } } })

  nextReply = { Device: { result: { op: "display", display: { brightness_percent: 105 } } } }
  await assert.rejects(() => device.display.setBrightness(kernelId, 50), /did not answer the display request/)
})

test("deviceRefusal extracts kernel error code and plain message", () => {
  const wrongPass = deviceRefusal(new Error("local transport `device` failed: That Wi-Fi password did not work. Type it again. (code=wifi_password_wrong retryable=false)"), "Could not join.")
  assert.equal(wrongPass.code, "wifi_password_wrong")
  assert.match(wrongPass.text, /did not work/)

  const wrongPin = deviceRefusal(new Error("local transport `device` failed: Wrong SIM PIN. 2 tries left. (code=sim_pin_wrong retryable=false)"), "Could not unlock SIM.")
  assert.equal(wrongPin.code, "sim_pin_wrong")
  assert.match(wrongPin.text, /2 tries left/)
})

const ossRoot = process.env.CHARIOX_OSS_ROOT
const fixturePath = ossRoot ? join(ossRoot, "apps/kernel/src/local/api/tests/protocol_shapes/device-1040.json") : null

test("wire contract matches OSS Device and SIM PUK fixtures at protocol 1040", { skip: !fixturePath || !existsSync(fixturePath) }, async () => {
  const fixture = JSON.parse(readFileSync(fixturePath!, "utf8")) as Record<string, unknown>
  const pukPath = join(ossRoot!, "apps/kernel/src/local/api/tests/protocol_shapes/device-sim-puk-1040.json")
  const pukFixture = JSON.parse(readFileSync(pukPath, "utf8")) as Record<string, unknown>
  fixture.mobile_unlock_sim_puk_request = pukFixture.mobile_unlock_sim_puk_request
  const sent: KernelRequest[] = []
  let reply: Record<string, unknown> = {}
  const device = startKernelDevice(async (_id, req) => { sent.push(req); return reply })

  const check = async (reqKey: string, replyKey: string, call: () => Promise<unknown>) => {
    reply = fixture[replyKey] as Record<string, unknown>
    assert.ok(reply, `missing fixture reply ${replyKey}`)
    await call()
    assert.deepEqual(sent.at(-1), fixture[reqKey], `${reqKey} wire mismatch`)
  }
  await check("areas_request", "areas", () => device.areas(kernelId))
  await check("wifi_status_request", "wifi_state", () => device.wifi.status(kernelId))
  await check("wifi_set_enabled_request", "wifi_state", () => device.wifi.setEnabled(kernelId, true))
  await check("wifi_scan_request", "wifi_state", () => device.wifi.scan(kernelId))
  await check("wifi_connect_request", "wifi_state", () => device.wifi.connect(kernelId, "Home"))
  await check("wifi_connect_password_request", "wifi_state", () => device.wifi.connect(kernelId, "Neighbour", { password_ref: "home-wifi" }))
  await check("wifi_forget_request", "wifi_state", () => device.wifi.forget(kernelId, "Home"))
  await check("bluetooth_status_request", "bluetooth_state", () => device.bluetooth.status(kernelId))
  await check("bluetooth_set_enabled_request", "bluetooth_state", () => device.bluetooth.setEnabled(kernelId, false))
  await check("bluetooth_set_discovering_request", "bluetooth_state", () => device.bluetooth.setDiscovering(kernelId, true))
  await check("bluetooth_pair_request", "bluetooth_state", () => device.bluetooth.pair(kernelId, "AA:00:00:00:00:03"))
  await check("bluetooth_connect_request", "bluetooth_state", () => device.bluetooth.connect(kernelId, "AA:00:00:00:00:03"))
  await check("bluetooth_disconnect_request", "bluetooth_state", () => device.bluetooth.disconnect(kernelId, "AA:00:00:00:00:03"))
  await check("bluetooth_forget_request", "bluetooth_state", () => device.bluetooth.forget(kernelId, "AA:00:00:00:00:03"))
  await check("mobile_status_request", "mobile_state", () => device.mobile.status(kernelId))
  await check("mobile_set_data_enabled_request", "mobile_state", () => device.mobile.setDataEnabled(kernelId, true))
  await check("mobile_set_data_roaming_request", "mobile_state", () => device.mobile.setDataRoaming(kernelId, false))
  await check("mobile_unlock_sim_request", "mobile_state", () => device.mobile.unlockSim(kernelId, "0000"))
  await check("mobile_unlock_sim_puk_request", "mobile_state", () => device.mobile.unlockSimPuk(kernelId, "87654321", "2468"))
  await check("sound_status_request", "sound_state", () => device.sound.status(kernelId))
  await check("sound_set_volume_request", "sound_state", () => device.sound.setVolume(kernelId, "output", 40))
  await check("sound_set_muted_request", "sound_state", () => device.sound.setMuted(kernelId, "input", true))
  await check("sound_set_default_request", "sound_state", () => device.sound.setDefault(kernelId, "output", 46))
  await check("sound_set_ringer_volume_request", "sound_state_with_ringer", () => device.sound.setVolume(kernelId, "ringer", 35))
  await check("sound_set_ringer_muted_request", "sound_state_with_ringer", () => device.sound.setMuted(kernelId, "ringer", true))
  await check("display_status_request", "display_state", () => device.display.status(kernelId))
  await check("display_set_brightness_request", "display_state", () => device.display.setBrightness(kernelId, 50))
  await check("power_status_request", "power_state", () => device.power.status(kernelId))
  await check("airplane_status_request", "airplane_state", () => device.airplane.status(kernelId))
  await check("airplane_set_enabled_request", "airplane_state", () => device.airplane.setEnabled(kernelId, true))
  await check("notifications_status_request", "notifications_state", () => device.notifications.status(kernelId))
  await check("notifications_set_do_not_disturb_request", "notifications_state", () => device.notifications.setDoNotDisturb(kernelId, true))

  for (const key of ["mobile_state_roaming", "mobile_state_pin_required", "mobile_state_puk_required", "mobile_state_carrier_locked", "mobile_state_no_sim"]) {
    reply = fixture[key] as Record<string, unknown>
    await device.mobile.status(kernelId)
  }
  for (const key of ["sound_state_no_devices"]) {
    reply = fixture[key] as Record<string, unknown>
    await device.sound.status(kernelId)
  }
  for (const key of ["power_state_discharging", "power_state_charging", "power_state_not_charging", "power_state_critical", "power_state_shutdown_imminent"]) {
    reply = fixture[key] as Record<string, unknown>
    await device.power.status(kernelId)
  }

  const areasEvt = fixture.device_areas_changed_event as { body: { snapshot: { data: unknown } } }
  assert.ok(deviceAreasResource.sanitize(areasEvt.body.snapshot.data), "device_areas_changed_event must sanitize")
  const areaEvt = fixture.device_area_changed_event as { body: { snapshot: { data: unknown } } }
  assert.ok(devicePowerResource.sanitize(areaEvt.body.snapshot.data), "device_area_changed_event must sanitize")
})

test("1090 airplane and notification states decode strictly from status, writes and live device feeds", async () => {
  const commands: unknown[] = []
  const airplane = { enabled: false, wifi: true, mobile: false, bluetooth: true }
  const notifications = { do_not_disturb: true }
  const device = startKernelDevice(async (_, request) => {
    const { command } = request.Device as { command: { op: string } }
    commands.push(command)
    return { Device: { result: { op: command.op, airplane, notifications } } }
  })
  assert.deepEqual(await device.airplane.status(kernelId), airplane)
  assert.deepEqual(await device.airplane.setEnabled(kernelId, false), airplane)
  assert.deepEqual(await device.notifications.status(kernelId), notifications)
  assert.deepEqual(await device.notifications.setDoNotDisturb(kernelId, true), notifications)
  assert.deepEqual(commands, [
    { op: "airplane", action: "status" }, { op: "airplane", action: "set_enabled", enabled: false },
    { op: "notifications", action: "status" }, { op: "notifications", action: "set_do_not_disturb", enabled: true },
  ])
  for (const [op, value] of Object.entries({ airplane, notifications })) {
    const resource = deviceResources.find(resource => resource.name === "device." + op)!
    assert.deepEqual(resource.sanitize({ result: { op, [op]: value } }), value)
    assert.equal(resource.sanitize({ result: { op, [op]: { enabled: true, do_not_disturb: "no" } } }), undefined)
  }
})

test("deviceCameraResource unpacks live camera feed envelopes and startKernelDevice.camera answers with the state", async () => {
  const state = {
    revision: 4,
    cameras: [{ id: "back-main", name: "Back Camera", facing: "back", resolutions: [{ width: 1280, height: 720 }], has_flash: true, min_zoom_tenths: 10, max_zoom_tenths: 40, rotation_degrees: 90 }],
    settings: { camera_id: "back-main", resolution: { width: 1280, height: 720 }, flash: "on", timer_seconds: 3, zoom_tenths: 15, mode: "photo" },
    active: { in_use: true, recording: false, viewfinder_open: true, active_camera_id: "back-main", actor: "agent:assistant", since_ms: 42 },
    save_dir: "/home/mobian/Pictures/Camera",
    gallery: [],
    deleted: [],
  }
  const unpacked = deviceCameraResource.sanitize({ result: { op: "camera", camera: { kind: "state", state } } })
  assert.ok(unpacked)
  assert.equal(unpacked.active.in_use, true)
  assert.equal(unpacked.active.actor, "agent:assistant")

  const sent: unknown[] = []
  const dev = startKernelDevice(async (_id, req) => {
    sent.push(req)
    return { Device: { result: { op: "camera", camera: { kind: "state", state } } } }
  })
  const reply = await dev.camera.status(kernelId)
  assert.equal(reply.revision, 4)
  assert.deepEqual(sent[0], { Device: { command: { op: "camera", action: "status" } } })
})

test("Mobile keeps the reported number only for a ready SIM in memory", () => {
  const ready = {
    sim: { state: "ready" }, registration: "home", signal_percent: 67,
    data_enabled: true, data_connected: true, data_roaming_allowed: false,
  }
  const reported = { ...ready, own_number: "+1 202 555 0123" }
  assert.equal(deviceMobileResource.cache, "memory")
  assert.deepEqual(deviceMobileResource.sanitize({ result: { op: "mobile", mobile: reported } }), reported)
  assert.deepEqual(deviceMobileResource.sanitize(ready), ready)
  for (const state of ["missing", "pin_required", "puk_required", "carrier_locked"]) {
    const sim = { state }
    assert.deepEqual(deviceMobileResource.sanitize({ ...reported, sim }), { ...ready, sim })
  }
})

test("default input mute helpers read status, tolerate unavailable sound service, and unmute input cleanly", async () => {
  assert.equal(isDefaultInputMuted({ outputs: [], inputs: [{ id: 52, name: "Mic2", default: true, volume_percent: 100, muted: true }] }), true)
  assert.equal(isDefaultInputMuted({ outputs: [], inputs: [{ id: 52, name: "Mic2", default: true, volume_percent: 100, muted: false }] }), false)
  assert.equal(isDefaultInputMuted({ outputs: [], inputs: [] }), false)

  let muted = true
  const commands: unknown[] = []
  const request = async (_id: KernelId, body: KernelRequest) => {
    const cmd = (body as { Device?: { command?: { op?: string; action?: string; target?: string; muted?: boolean } } }).Device?.command
    commands.push(cmd)
    if (cmd?.op === "sound" && cmd.action === "set_muted" && cmd.target === "input") muted = Boolean(cmd.muted)
    return { Device: { result: { op: "sound", sound: { outputs: [], inputs: [{ id: 52, name: "Mic2", default: true, volume_percent: 100, muted }] } } } }
  }
  assert.equal(await readDefaultInputMuted(request, kernelId), true)
  assert.equal(await unmuteDefaultInput(request, kernelId), true)
  assert.equal(muted, false)
  assert.equal(await readDefaultInputMuted(request, kernelId), false)
  assert.deepEqual(commands, [
    { op: "sound", action: "status" },
    { op: "sound", action: "set_muted", target: "input", muted: false },
    { op: "sound", action: "status" },
  ])

  const unsupported = async () => { throw new Error("unknown variant `Device`") }
  assert.equal(await readDefaultInputMuted(unsupported, kernelId), false)
})

test("the device feed keeps lock alongside Location and the other system areas", () => {
  const areas = ["network", "bluetooth", "modem", "sound", "display", "power", "lock", "airplane", "notifications", "camera", "location"]
    .map(area => ({ area, availability: { state: "available", service: area } }))
  assert.deepEqual(deviceAreasResource.sanitize({ result: { op: "areas", areas } }), areas)
})

test("row 1399: powerStateOf decodes all not_charging_reason values and ignores unknown future reasons without dropping PowerState", () => {
  const base = { battery_percent: 74, on_external_power: true, warning: "none", state: "not_charging" }
  assert.deepEqual(devicePowerResource.sanitize({ result: { op: "power", power: base } }), base)
  for (const reason of ["thermal", "charge_limit", "paused", "weak_charger", "full"] as const) {
    assert.deepEqual(
      devicePowerResource.sanitize({ result: { op: "power", power: { ...base, not_charging_reason: reason } } }),
      { ...base, not_charging_reason: reason },
    )
  }
  assert.deepEqual(
    devicePowerResource.sanitize({ result: { op: "power", power: { ...base, not_charging_reason: "future_reason" } } }),
    base,
  )
  assert.deepEqual(
    devicePowerResource.sanitize({ result: { op: "power", power: { ...base, not_charging_reason: null } } }),
    base,
  )
})

test("soundStateOf decodes optional ringer state strictly and startKernelDevice.sound targets ringer", async () => {
  const baseSound = {
    outputs: [{ id: 10, name: "Phone Speaker", default: true, volume_percent: 42, muted: false }],
    inputs: [{ id: 20, name: "Internal Mic", default: true, volume_percent: 75, muted: false }],
  }
  const withoutRinger = soundStateOf(baseSound)
  assert.deepEqual(withoutRinger, baseSound)
  assert.equal("ringer" in withoutRinger!, false)

  const withRinger = { ...baseSound, ringer: { volume_percent: 35, muted: false } }
  assert.deepEqual(soundStateOf(withRinger), withRinger)
  assert.deepEqual(deviceSoundResource.sanitize({ result: { op: "sound", sound: withRinger } }), withRinger)
  assert.deepEqual(deviceSoundResource.sanitize({ result: { op: "sound", sound: baseSound } }), baseSound)

  assert.equal(soundStateOf({ ...baseSound, ringer: { volume_percent: 101, muted: false } }), undefined)
  assert.equal(soundStateOf({ ...baseSound, ringer: { volume_percent: 35, muted: "no" } }), undefined)
  assert.equal(soundStateOf({ ...baseSound, ringer: null }), undefined)

  const commands: unknown[] = []
  let ringer = { volume_percent: 35, muted: false }
  const device = startKernelDevice(async (_id, request) => {
    const cmd = (request as { Device?: { command?: { op?: string; action?: string; target?: string; percent?: number; muted?: boolean } } }).Device?.command
    commands.push(cmd)
    if (cmd?.op === "sound" && cmd.action === "set_volume" && cmd.target === "ringer" && typeof cmd.percent === "number") {
      ringer = { ...ringer, volume_percent: cmd.percent }
    } else if (cmd?.op === "sound" && cmd.action === "set_muted" && cmd.target === "ringer" && typeof cmd.muted === "boolean") {
      ringer = { ...ringer, muted: cmd.muted }
    }
    return { Device: { result: { op: "sound", sound: { ...baseSound, ringer } } } }
  })

  const afterVol = await device.sound.setVolume(kernelId, "ringer", 45)
  assert.deepEqual(afterVol.ringer, { volume_percent: 45, muted: false })
  const afterMute = await device.sound.setMuted(kernelId, "ringer", true)
  assert.deepEqual(afterMute.ringer, { volume_percent: 45, muted: true })
  assert.deepEqual(commands, [
    { op: "sound", action: "set_volume", target: "ringer", percent: 45 },
    { op: "sound", action: "set_muted", target: "ringer", muted: true },
  ])
})

test("Row 2666: soundStateOf preserves boolean vibration, rejects non-boolean values, and setVibration sends set_vibration", async () => {
  const baseSound = {
    outputs: [{ id: 1, name: "Speaker", default: true, volume_percent: 50, muted: false }],
    inputs: [{ id: 2, name: "Mic", default: true, volume_percent: 80, muted: false }],
    ringer: { volume_percent: 55, muted: false },
  }
  assert.equal(soundStateOf({ ...baseSound, vibration: false })?.vibration, false)
  assert.equal(soundStateOf({ ...baseSound, vibration: true })?.vibration, true)
  assert.equal("vibration" in (soundStateOf(baseSound) ?? {}), false)
  assert.equal(soundStateOf({ ...baseSound, vibration: "off" }), undefined)
  assert.equal(soundStateOf({ ...baseSound, vibration_error: "Couldn’t read the vibration setting." })?.vibration_error, "Couldn’t read the vibration setting.")
  assert.equal(soundStateOf({ ...baseSound, vibration_error: 42 }), undefined)

  const commands: unknown[] = []
  let vibration = false
  const device = startKernelDevice(async (_id, request) => {
    const cmd = (request as { Device?: { command?: { op?: string; action?: string; enabled?: boolean } } }).Device?.command
    commands.push(cmd)
    if (cmd?.op === "sound" && cmd.action === "set_vibration" && typeof cmd.enabled === "boolean") {
      vibration = cmd.enabled
    }
    return { Device: { result: { op: "sound", sound: { ...baseSound, vibration } } } }
  })

  const afterOn = await device.sound.setVibration(kernelId, true)
  assert.equal(afterOn.vibration, true)
  const afterOff = await device.sound.setVibration(kernelId, false)
  assert.equal(afterOff.vibration, false)
  assert.deepEqual(commands, [
    { op: "sound", action: "set_vibration", enabled: true },
    { op: "sound", action: "set_vibration", enabled: false },
  ])
})

test("Location has two machine switches and the shared feed discards all positions", async () => {
  const state = { enabled: true, allow_agents: false, in_use: true, tracking: true, actor: "You", interval_s: 5, issue: null }
  const result = { op: "location", location: { ...state, points: [{ latitude_e7: 100 }], track: { point_count: 1 } } }
  assert.deepEqual(deviceLocationResource.sanitize({ result }), state)
  assert.equal(deviceLocationResource.sanitize({ ...state, allow_agents: "yes" }), undefined)
  const sent: KernelRequest[] = []
  const device = startKernelDevice(async (_, request) => {
    sent.push(request)
    return { Device: { result } }
  })
  assert.deepEqual(await device.location.setEnabled(kernelId, true), state)
  await device.location.setAgents(kernelId, false)
  await device.location.stop(kernelId)
  assert.deepEqual(sent, [
    { Device: { command: { op: "location", action: "set_enabled", enabled: true } } },
    { Device: { command: { op: "location", action: "set_agents", allowed: false } } },
    { Device: { command: { op: "location", action: "stop" } } },
  ])
})

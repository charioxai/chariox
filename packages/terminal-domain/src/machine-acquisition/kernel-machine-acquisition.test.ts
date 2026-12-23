// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import type { OutlineKernel } from "../navigator/outline.js"
import { OffloadSettingError, kernelSupportsOffloadDefaultPolicy, kernelSupportsOffloadLimits, offloadDefaultPolicyMinimumProtocolVersion, offloadDefaultPolicyPath, offloadDefaultPolicyShown, offloadLimitsShown, offloadWithoutAskingPath, offloadWithoutAskingResource, startKernelMachineAcquisition } from "./kernel-machine-acquisition.js"
const kernel = "kernel-a" as KernelId
const defaults = { dailyCapMicros: null, defaultPolicy: "off" as const }
const ready = async () => {}

test("OF-50 the combined permission is Off until the kernel reports it On", async () => {
  const answers = [{ UserConfig: { config: {} } }, { UserConfig: { config: { agents: {} } } }, { UserConfig: { config: { agents: { offload_without_asking: false } } } }, { UserConfig: { config: { agents: { offload_without_asking: true } } } }]
  const asked: KernelRequest[] = []
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => { asked.push(request); return answers.shift()! }, ready)
  for (const enabled of [false, false, false, true]) assert.deepEqual(await acquisition.offloadSetting(kernel), { enabled, ...defaults })
  assert.deepEqual(asked[0], { GetUserConfig: null })
})

test("OF-50 changing permission reads back the kernel's confirmed value", async () => {
  const sent: KernelRequest[] = []
  let enabled = false
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) { enabled = (request.SetUserConfigValue as { value: string }).value === "true"; return { UserConfigUpdated: {} } }
    return { UserConfig: { config: { agents: { offload_without_asking: enabled } } } }
  }, ready)
  assert.equal((await acquisition.changeOffload(kernel, { key: "enabled", value: true })).enabled, true)
  assert.equal((await acquisition.changeOffload(kernel, { key: "enabled", value: false })).enabled, false)
  assert.deepEqual(sent, [
    { SetUserConfigValue: { path: offloadWithoutAskingPath, value: "true" } }, { GetUserConfig: null },
    { SetUserConfigValue: { path: offloadWithoutAskingPath, value: "false" } }, { GetUserConfig: null },
  ])
})

// Row 981: the daily budget is the one limit; a class list and a machine count are not settings.
test("the budget is one key: set writes it, null unsets it back to the account's daily limit", async () => {
  const sent: KernelRequest[] = []
  const agents: Record<string, unknown> = { offload_without_asking: true, offload_classes: ["small"], offload_max_machines: 2 }
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) {
      const { path, value } = request.SetUserConfigValue as { path: string; value: string }
      agents[path.slice("agents.".length)] = Number(value)
      return { UserConfigUpdated: {} }
    }
    if ("UnsetUserConfigValue" in request) { delete agents[(request.UnsetUserConfigValue as { path: string }).path.slice("agents.".length)]; return { UserConfigUpdated: {} } }
    return { UserConfig: { config: { agents: { ...agents } } } }
  }, ready)
  assert.deepEqual(await acquisition.changeOffload(kernel, { key: "dailyCapMicros", value: 5_000_000 }), { enabled: true, dailyCapMicros: 5_000_000, defaultPolicy: "off" }, "what an older kernel still answers about classes or a count is not part of the setting")
  assert.deepEqual(await acquisition.changeOffload(kernel, { key: "dailyCapMicros", value: null }), { enabled: true, dailyCapMicros: null, defaultPolicy: "off" })
  assert.deepEqual(sent.filter(request => !("GetUserConfig" in request)), [
    { SetUserConfigValue: { path: "agents.offload_daily_cap_micros", value: "5000000" } },
    { UnsetUserConfigValue: { path: "agents.offload_daily_cap_micros" } },
  ])
})

test("only a connected kernel of protocol 1015 or later shows the limits", () => {
  const at = (protocol: number | undefined, state = "connected") => ({ connectivity: { state, protocol } }) as unknown as OutlineKernel
  assert.equal(kernelSupportsOffloadLimits(at(1015)), true)
  assert.equal(kernelSupportsOffloadLimits(at(1016)), true)
  assert.equal(kernelSupportsOffloadLimits(at(1014)), false)
  assert.equal(kernelSupportsOffloadLimits(at(undefined)), false)
  assert.equal(kernelSupportsOffloadLimits(at(1015, "offline")), false)
})

test("a kernel being reached again shows the limits only if it took them when it last answered", () => {
  const at = (state: string, protocol?: number) => ({ connectivity: { state, protocol } }) as unknown as OutlineKernel
  const confirmed = (limits: boolean, enabled = true) => ({ enabled, dailyCapMicros: null, defaultPolicy: "off" as const, limits, defaultPolicySupported: true })
  assert.equal(offloadLimitsShown(at("connected", 1015), confirmed(false)), true)
  assert.equal(offloadLimitsShown(at("connected", 1014), confirmed(true)), false)
  assert.equal(offloadLimitsShown(at("reconnecting"), confirmed(true)), true)
  assert.equal(offloadLimitsShown(at("offline"), confirmed(false)), false)
  assert.equal(offloadLimitsShown(at("reconnecting"), confirmed(true, false)), false)
})

test("a change made while the kernel is being reached again is sent once when it can be, and not at all when it cannot", async () => {
  const sent: KernelRequest[] = []
  let open!: () => void
  const link = new Promise<void>(done => { open = done })
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
    sent.push(request)
    return "SetUserConfigValue" in request ? { UserConfigUpdated: {} } : { UserConfig: { config: { agents: { offload_without_asking: true, offload_daily_cap_micros: 2_000_000 } } } }
  }, () => link)
  const change = acquisition.changeOffload(kernel, { key: "dailyCapMicros", value: 2_000_000 })
  await new Promise(done => setTimeout(done, 10))
  assert.deepEqual(sent, [], "nothing is sent before the link is up")
  open()
  assert.equal((await change).dailyCapMicros, 2_000_000)
  assert.deepEqual(sent, [{ SetUserConfigValue: { path: "agents.offload_daily_cap_micros", value: "2000000" } }, { GetUserConfig: null }])
  const undelivered: KernelRequest[] = []
  const unreachable = startKernelMachineAcquisition(async (_kernel, request) => { undelivered.push(request); return {} }, async () => { throw new Error("Could not reach studio. Try again when it is back.") })
  await assert.rejects(unreachable.changeOffload(kernel, { key: "enabled", value: false }), /Could not reach studio/)
  assert.deepEqual(undelivered, [], "a change that cannot be delivered is never sent")
})

test("a remembered setting keeps only its own fields", () => {
  assert.deepEqual(offloadWithoutAskingResource.sanitize({ enabled: true, classes: ["small"], maxMachines: 2, dailyCapMicros: 5_000_000, defaultPolicy: "when_busy", limits: true, defaultPolicySupported: true, token: "x" }), { enabled: true, dailyCapMicros: 5_000_000, defaultPolicy: "when_busy", limits: true, defaultPolicySupported: true })
  assert.equal(offloadWithoutAskingResource.sanitize(true), undefined)
  assert.equal(offloadWithoutAskingResource.sanitize({ enabled: true, dailyCapMicros: -1, defaultPolicy: "off", limits: true, defaultPolicySupported: true }), undefined)
  assert.equal(offloadWithoutAskingResource.sanitize({ enabled: true, dailyCapMicros: null }), undefined, "a setting remembered without whether its kernel takes the limits is read again")
})

test("Row 672 Settings default remote-job policy requires protocol 1042 and persists agents.offload_default_policy", async () => {
  const at = (protocol: number | undefined, state = "connected") => ({ connectivity: { state, protocol } }) as unknown as OutlineKernel
  assert.equal(kernelSupportsOffloadDefaultPolicy(at(offloadDefaultPolicyMinimumProtocolVersion)), true)
  assert.equal(kernelSupportsOffloadDefaultPolicy(at(offloadDefaultPolicyMinimumProtocolVersion - 1)), false)
  assert.equal(kernelSupportsOffloadDefaultPolicy(at(offloadDefaultPolicyMinimumProtocolVersion, "offline")), false)
  const confirmed = (defaultPolicySupported: boolean) => ({ enabled: false, dailyCapMicros: null, defaultPolicy: "when_busy" as const, limits: true, defaultPolicySupported })
  assert.equal(offloadDefaultPolicyShown(at(1042), confirmed(false)), true)
  assert.equal(offloadDefaultPolicyShown(at(1041), confirmed(true)), false)
  assert.equal(offloadDefaultPolicyShown(at(undefined, "reconnecting"), confirmed(true)), true)
  assert.equal(offloadDefaultPolicyShown(at(undefined, "offline"), confirmed(false)), false)
  const sent: KernelRequest[] = []
  let defaultPolicy = "off"
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) {
      defaultPolicy = (request.SetUserConfigValue as { value: string }).value
      return { UserConfigUpdated: {} }
    }
    return { UserConfig: { config: { agents: { offload_default_policy: defaultPolicy } } } }
  }, ready)
  assert.deepEqual(await acquisition.changeOffload(kernel, { key: "defaultPolicy", value: "when_busy" }), { enabled: false, dailyCapMicros: null, defaultPolicy: "when_busy" })
  assert.deepEqual(sent, [
    { SetUserConfigValue: { path: offloadDefaultPolicyPath, value: "when_busy" } },
    { GetUserConfig: null },
  ])
})

test("a kernel that does not answer with its settings, or does not confirm, is an error", async () => {
  await assert.rejects(startKernelMachineAcquisition(async () => ({ Error: { code: "x" } }), ready).offloadSetting(kernel), /did not answer with its settings/)
  await assert.rejects(startKernelMachineAcquisition(async () => ({}), ready).changeOffload(kernel, { key: "enabled", value: true }), /did not confirm/)
  await assert.rejects(startKernelMachineAcquisition(async () => { throw new Error("unsupported user config key") }, ready).changeOffload(kernel, { key: "enabled", value: true }), /unsupported user config key/)
})

test("the kernel's reading of the account limits is asked for as it is, and a failed read rejects", async () => {
  const reading = { MachineAcquisition: { result: { limits: { account: null, no_ask: {} } } } }
  const asked: KernelRequest[] = []
  let fail = false
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => { asked.push(request); if (fail) throw new Error("The machine did not answer."); return reading }, ready)
  assert.deepEqual(await acquisition.accountLimits(kernel), reading)
  fail = true
  await assert.rejects(acquisition.accountLimits(kernel), /did not answer/, "a failed read is not 'no account'")
  assert.deepEqual(asked[0], { MachineAcquisition: { action: "limits" } })
})

for (const phase of ["not_sent", "unknown", "acknowledged"] as const) {
  test(`the public no-ask client preserves the ${phase} phase without inventing a kernel code`, async () => {
    const requests: KernelRequest[] = []
    const diagnostic = new Error(`controlled ${phase} diagnostic`)
    const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
      requests.push(request)
      if ("SetUserConfigValue" in request && phase === "acknowledged") return { UserConfigUpdated: {} }
      throw diagnostic
    }, async () => { if (phase === "not_sent") throw diagnostic })
    await assert.rejects(acquisition.changeOffload(kernel, { key: "enabled", value: true }), error => {
      assert.ok(error instanceof OffloadSettingError)
      assert.equal(error.phase, phase)
      assert.equal(error.cause, diagnostic)
      assert.equal("code" in error, false, "a client phase is not a synthetic kernel error")
      return true
    })
    assert.deepEqual(requests, phase === "not_sent" ? [] : [
      { SetUserConfigValue: { path: offloadWithoutAskingPath, value: "true" } },
      ...(phase === "acknowledged" ? [{ GetUserConfig: null }] : []),
    ])
  })
}

test("a typed published-but-unconfirmed kernel error retains its exact public identity", async () => {
  const error = Object.assign(new Error("controlled published diagnostic"), { code: "config_published_durability_unconfirmed", retryable: false })
  const acquisition = startKernelMachineAcquisition(async () => { throw error }, ready)
  await assert.rejects(acquisition.changeOffload(kernel, { key: "dailyCapMicros", value: 2_000_000 }), actual => actual === error)
})

test("the public no-ask client announces only its actual post-ACK read", async () => {
  const events: string[] = []
  let acknowledged = false
  const acquisition = startKernelMachineAcquisition(async (_kernel, request) => {
    if ("SetUserConfigValue" in request) { events.push("set"); acknowledged = true; return { UserConfigUpdated: {} } }
    events.push("get")
    return { UserConfig: { config: { agents: { offload_without_asking: true, offload_daily_cap_micros: 2_000_000 } } } }
  }, async () => { events.push("ready") })
  assert.equal((await acquisition.changeOffload(kernel, { key: "dailyCapMicros", value: 2_000_000 }, () => {
    assert.equal(acknowledged, true, "the read observer is not a mutation-start stamp")
    events.push("read-start")
  })).dailyCapMicros, 2_000_000)
  assert.deepEqual(events, ["ready", "set", "read-start", "get"])
  for (const phase of ["unknown", "acknowledged"] as const) {
    const diagnostic = new Error(`controlled ${phase} ordering diagnostic`)
    let reads = 0
    const failing = startKernelMachineAcquisition(async (_kernel, request) => {
      if ("SetUserConfigValue" in request && phase === "acknowledged") return { UserConfigUpdated: {} }
      throw diagnostic
    }, ready)
    await assert.rejects(failing.changeOffload(kernel, { key: "enabled", value: true }, () => { reads++ }), error => {
      assert.ok(error instanceof OffloadSettingError)
      assert.equal(error.phase, phase)
      assert.equal(error.cause, diagnostic)
      return true
    })
    assert.equal(reads, phase === "acknowledged" ? 1 : 0, "only an actual post-ACK Get is stamped, including a failed Get")
  }
})

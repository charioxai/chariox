import assert from "node:assert/strict"
import test from "node:test"
import { parseShellCommand } from "./shell-core.js"
import { executeConfigCommand } from "./shell-config-command.js"

test("offload setting defaults Off, writes the kernel and reads back its confirmed state", async () => {
  let enabled: boolean | undefined
  const requests: Record<string, unknown>[] = []
  const client = { send: async (request: Record<string, unknown>) => {
    requests.push(request)
    if (request.SetUserConfigValue) {
      const input = request.SetUserConfigValue as { path: string; value: string }
      assert.equal(input.path, "agents.offload_without_asking")
      enabled = input.value === "true"
      return { UserConfigUpdated: { path: "settings", config: { version: 1, agents: { offload_without_asking: enabled } } } }
    }
    return { UserConfig: { path: "settings", config: { version: 1, agents: { offload_without_asking: enabled } } } }
  } }
  const read = await executeConfigCommand(parseShellCommand("config agents-offload"), { client })
  assert.equal(read.ok, true)
  assert.match(read.message ?? "", /Offload and acquire machines without asking: Ask every time/)
  const on = await executeConfigCommand(parseShellCommand("config agents-offload budget"), { client })
  assert.equal(on.ok, true)
  assert.match(on.message ?? "", /: Within budget/)
  assert.equal(requests.filter(request => !request.MachineAcquisition).length, 3, "the account read comes after the config requests")
  const off = await executeConfigCommand(parseShellCommand("config agents-offload ask"), { client })
  assert.equal(off.ok, true)
  assert.match(off.message ?? "", /: Ask every time/)
  const legacyOn = await executeConfigCommand(parseShellCommand("config agents-offload on"), { client })
  assert.equal(legacyOn.ok, true)
  assert.match(legacyOn.message ?? "", /: Within budget/)
  const legacyOff = await executeConfigCommand(parseShellCommand("config agents-offload off"), { client })
  assert.equal(legacyOff.ok, true)
  assert.match(legacyOff.message ?? "", /: Ask every time/)
})

test("offload limits change one key each, unset back to the defaults, and the summary names them", async () => {
  const agents: Record<string, unknown> = { offload_without_asking: true }
  const requests: Record<string, unknown>[] = []
  const client = { send: async (request: Record<string, unknown>) => {
    requests.push(request)
    const set = request.SetUserConfigValue as { path: string; value: string } | undefined
    const unset = request.UnsetUserConfigValue as { path: string } | undefined
    if (set) agents[set.path.replace("agents.", "")] = set.path.endsWith("classes") ? set.value.split(",") : set.path.endsWith("asking") ? set.value === "true" : Number(set.value)
    if (unset) delete agents[unset.path.replace("agents.", "")]
    const config = { version: 1, agents: { ...agents } }
    return set || unset ? { UserConfigUpdated: { path: "settings", config } } : { UserConfig: { path: "settings", config } }
  } }
  const run = (line: string) => executeConfigCommand(parseShellCommand(line), { client })
  assert.match((await run("config agents-offload")).message ?? "", /Within budget \(allowed sizes: the smallest offered; at most 4 at the same time; no daily approval threshold\)/)
  await run("config agents-offload classes small,medium")
  await run("config agents-offload max 2")
  const capped = await run("config agents-offload cap 5.25")
  assert.deepEqual(requests.filter(r => r.SetUserConfigValue).map(r => r.SetUserConfigValue), [
    { path: "agents.offload_classes", value: "small,medium" },
    { path: "agents.offload_max_machines", value: "2" },
    { path: "agents.offload_daily_cap_micros", value: "5250000" },
  ])
  assert.match(capped.message ?? "", /allowed sizes: small, medium; at most 2 at the same time; new machines require approval once daily spend reaches 5.25 in the account's currency/)
  await run("config agents-offload classes smallest")
  await run("config agents-offload max default")
  const reset = await run("config agents-offload cap none")
  assert.match(reset.message ?? "", /allowed sizes: the smallest offered; at most 4 at the same time; no daily approval threshold/)
  for (const bad of ["config agents-offload cap 5.1234567", "config agents-offload cap -1", "config agents-offload max", "config agents-offload fast"]) {
    const refused = await run(bad)
    assert.equal(refused.ok, false, bad)
    assert.match(refused.message ?? "", /usage: config agents-offload/)
  }
})

test("the offload summary says when the account's limits lower the person's own", async () => {
  const limits = (clamped: boolean) => ({ MachineAcquisition: { result: { limits: {
    account: { machines_at_once: 2, spend_per_day_micros: 3_000_000, currency: "EUR", version: 1 },
    no_ask: { enabled: true, machines_at_once: 6, spend_per_day_micros: null, classes: null, effective_machines_at_once: 2, effective_spend_per_day_micros: 3_000_000, clamped },
  } } } })
  const agents = { offload_without_asking: true, offload_max_machines: 6 }
  const client = (reading: Record<string, unknown> | "refused") => ({ send: async (request: Record<string, unknown>) => {
    if (request.MachineAcquisition) {
      if (reading === "refused") throw new Error("This kernel has no connected machine service")
      return reading
    }
    return { UserConfig: { path: "settings", config: { version: 1, agents } } }
  } })
  const read = (reading: Record<string, unknown> | "refused") => executeConfigCommand(parseShellCommand("config agents-offload"), { client: client(reading) })
  assert.match((await read(limits(true))).message ?? "", /at most 6 at the same time; no daily approval threshold\) The account limits them: at most 2 at the same time, 3 EUR per day\.$/)
  assert.doesNotMatch((await read(limits(false))).message ?? "", /account limits them/)
  const refused = await read("refused")
  assert.equal(refused.ok, true)
  assert.doesNotMatch(refused.message ?? "", /account limits them/)
})

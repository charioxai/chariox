import assert from "node:assert/strict"
import test from "node:test"
import { handleConfigSlashCommand } from "./config-command-handlers.js"

test("row 406: /config agents-offload manages the full no-ask offload budget and reports its limits", async () => {
  const notices: string[] = []
  const errors: string[] = []
  const sets: Array<[string, string]> = []
  const unsets: string[] = []
  const agents: Record<string, unknown> = {}

  const deps = {
    flashFooter: (message: string, tone: "info" | "error") => {
      if (tone === "error") errors.push(message)
    },
    appendNotice: (message: string) => notices.push(message),
    getUserConfig: async () => ({ path: "settings", config: { version: 1, agents: { ...agents } } }),
    setUserConfigValue: async (path: string, value: string) => {
      sets.push([path, value])
      const key = path.replace("agents.", "")
      agents[key] = key === "offload_without_asking"
        ? value === "true"
        : key === "offload_classes"
          ? value.split(",")
          : Number(value)
      return { path: "settings", config: { version: 1, agents: { ...agents } } }
    },
    unsetUserConfigValue: async (path: string) => {
      unsets.push(path)
      delete agents[path.replace("agents.", "")]
      return { path: "settings", config: { version: 1, agents: { ...agents } } }
    },
  }

  const run = (args: string[]) => handleConfigSlashCommand(deps, { kind: "config", args })

  await run(["agents-offload"])
  assert.match(notices.at(-1) ?? "", /Offload and rent without asking: Ask every time \(allowed sizes: the smallest offered; at most 4 at the same time; no daily cap\)/)

  await run(["agents-offload", "budget"])
  await run(["agents-offload", "classes", "small,medium"])
  await run(["agents-offload", "max", "2"])
  await run(["agents-offload", "cap", "5.5"])
  assert.deepEqual(sets, [
    ["agents.offload_without_asking", "true"],
    ["agents.offload_classes", "small,medium"],
    ["agents.offload_max_machines", "2"],
    ["agents.offload_daily_cap_micros", "5500000"],
  ])
  assert.match(notices.at(-1) ?? "", /Offload and rent without asking: Within budget \(allowed sizes: small, medium; at most 2 at the same time; at most 5.5 per day/)

  await run(["agents-offload", "classes", "smallest"])
  await run(["agents-offload", "max", "default"])
  await run(["agents-offload", "cap", "none"])
  await run(["agents-offload", "ask"])
  assert.deepEqual(unsets, [
    "agents.offload_classes",
    "agents.offload_max_machines",
    "agents.offload_daily_cap_micros",
  ])
  assert.match(notices.at(-1) ?? "", /Offload and rent without asking: Ask every time \(allowed sizes: the smallest offered; at most 4 at the same time; no daily cap\)/)

  await run(["agents-offload", "bogus"])
  assert.match(errors.at(-1) ?? "", /usage: \/config agents-offload \[budget\|ask\|on\|off/)
})

import assert from "node:assert/strict"
import test from "node:test"
import { parseSlashCommand } from "./commands.js"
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
          ? value.split(",").map(item => item.trim()).filter(Boolean)
          : Number(value)
      return { path: "settings", config: { version: 1, agents: { ...agents } } }
    },
    unsetUserConfigValue: async (path: string) => {
      unsets.push(path)
      delete agents[path.replace("agents.", "")]
      return { path: "settings", config: { version: 1, agents: { ...agents } } }
    },
  }

  const runSlash = (line: string) => {
    const parsed = parseSlashCommand(line)
    assert.equal(parsed?.kind, "config", `expected /config command for ${line}`)
    return handleConfigSlashCommand(deps, parsed)
  }

  await runSlash("/config agents-offload")
  assert.match(notices.at(-1) ?? "", /Offload and acquire machines without asking: Ask every time \(allowed sizes: the smallest offered; at most 4 at the same time; no daily approval threshold\)/)

  await runSlash("/config agents-offload budget")
  await runSlash('/config agents-offload classes "small, medium"')
  await runSlash("/config agents-offload max 2")
  await runSlash("/config agents-offload cap 5.5")
  assert.deepEqual(sets, [
    ["agents.offload_without_asking", "true"],
    ["agents.offload_classes", "small, medium"],
    ["agents.offload_max_machines", "2"],
    ["agents.offload_daily_cap_micros", "5500000"],
  ])
  assert.match(notices.at(-1) ?? "", /Offload and acquire machines without asking: Within budget \(allowed sizes: small, medium; at most 2 at the same time; new machines require approval once daily spend reaches 5.5 in the account's currency\)/)

  await runSlash("/config agents-offload classes smallest")
  await runSlash("/config agents-offload max default")
  await runSlash("/config agents-offload cap none")
  await runSlash("/config agents-offload ask")
  assert.deepEqual(unsets, [
    "agents.offload_classes",
    "agents.offload_max_machines",
    "agents.offload_daily_cap_micros",
  ])
  assert.match(notices.at(-1) ?? "", /Offload and acquire machines without asking: Ask every time \(allowed sizes: the smallest offered; at most 4 at the same time; no daily approval threshold\)/)

  await runSlash("/config agents-offload bogus")
  assert.match(errors.at(-1) ?? "", /usage: \/config agents-offload \[budget\|ask\|on\|off/)

  const setsBeforeUnterminated = sets.length
  const unsetsBeforeUnterminated = unsets.length
  await runSlash('/config agents-offload classes "small')
  assert.equal(errors.at(-1), "unterminated quote")
  assert.equal(sets.length, setsBeforeUnterminated)
  assert.equal(unsets.length, unsetsBeforeUnterminated)
})

test("row 406: /config set keeps JSON quotes intact without shell quote stripping", async () => {
  const notices: string[] = []
  const errors: string[] = []
  const sets: Array<[string, string]> = []

  const deps = {
    flashFooter: (message: string, tone: "info" | "error") => {
      if (tone === "error") errors.push(message)
    },
    appendNotice: (message: string) => notices.push(message),
    setUserConfigValue: async (path: string, value: string) => {
      sets.push([path, value])
      return { path: "settings", config: { version: 1 } }
    },
  }

  const parsed = parseSlashCommand('/config set web_bot_auth.projects ["project-id"]')
  assert.equal(parsed?.kind, "config")
  await handleConfigSlashCommand(deps, parsed)

  assert.deepEqual(errors, [])
  assert.deepEqual(sets, [["web_bot_auth.projects", '["project-id"]']])
})

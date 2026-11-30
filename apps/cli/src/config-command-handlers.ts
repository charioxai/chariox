import {
  agentsOffloadUsage,
  formatAgentsOffloadSummary,
  parseAgentsOffloadChange,
} from "@chariox/kernel-client"
import { visibleUserConfigEntries, workspaceLiveSyncUiEnabled } from "@chariox/kernel-client/workspace-live-sync-mode"
import type {
  CharioxUserConfigPayload,
  CharioxUserConfigSchemaPayload,
  UserConfigSchemaEntry,
} from "./cli-types.js"
import type { ParsedSlashCommand } from "./commands.js"
import {
  formatWorkspaceLiveSyncDefaultModeChangeMessage,
} from "@chariox/kernel-client/workspace-live-sync-mode"

type FooterTone = "info" | "error"

export type ConfigCommandHandlerDeps = {
  flashFooter: (message: string, tone: FooterTone) => void
  appendNotice: (message: string) => void
  getUserConfig?: () => Promise<CharioxUserConfigPayload>
  getUserConfigSchema?: () => Promise<CharioxUserConfigSchemaPayload>
  setUserConfigValue?: (path: string, value: string) => Promise<CharioxUserConfigPayload>
  unsetUserConfigValue?: (path: string) => Promise<CharioxUserConfigPayload>
}

export async function handleConfigSlashCommand(
  deps: ConfigCommandHandlerDeps,
  command: Extract<ParsedSlashCommand, { kind: "config" }>,
): Promise<void> {
  if (command.error) {
    deps.flashFooter(command.error, "error")
    return
  }
  const [subcommand, keyPath, ...rest] = command.args
  if (subcommand === "agents-offload") {
    const change = parseAgentsOffloadChange(keyPath, rest)
    if (change === "usage") {
      deps.flashFooter(agentsOffloadUsage.replace("config ", "/config "), "error")
      return
    }
    if (
      !deps.getUserConfig
      || (change && change.value !== null && !deps.setUserConfigValue)
      || (change && change.value === null && !deps.unsetUserConfigValue)
    ) {
      deps.flashFooter("user config is unavailable in this build", "error")
      return
    }
    if (change) {
      if (change.value === null) {
        await deps.unsetUserConfigValue!(change.path)
      } else {
        await deps.setUserConfigValue!(change.path, change.value)
      }
    }
    const payload = await deps.getUserConfig()
    deps.appendNotice(formatAgentsOffloadSummary(payload.config.agents))
    return
  }
  if (!subcommand || subcommand === "show") {
    await showUserConfig(deps)
    return
  }
  if (subcommand === "path") {
    await showUserConfigPath(deps)
    return
  }
  if (subcommand === "keys" || subcommand === "list") {
    await listUserConfigKeys(deps)
    return
  }
  if (subcommand === "schema") {
    await showUserConfigSchema(deps)
    return
  }
  if (subcommand === "set") {
    await setUserConfigValue(deps, keyPath, rest)
    return
  }
  if (subcommand === "unset") {
    await unsetUserConfigValue(deps, keyPath)
    return
  }
  if (subcommand === "workspace-live-sync") {
    if (!workspaceLiveSyncUiEnabled) { deps.flashFooter("This command is unavailable", "error"); return } // MP-08 OWNER-20: discontinued.
    await setWorkspaceLiveSyncMode(deps, keyPath, rest)
    return
  }
  deps.flashFooter(
    "usage: /config show | path | keys | schema | set <path> <value> | unset <path>",
    "error",
  )
}

function appendUserConfigEffects(
  deps: ConfigCommandHandlerDeps,
  payload: CharioxUserConfigPayload,
): void {
  const effects = payload.effects ?? []
  if (effects.length > 0) {
    deps.appendNotice(effects.map((effect) => effect.message).join("\n"))
  }
}

function formatConfigSchemaKeys(entries: UserConfigSchemaEntry[]): string {
  if (entries.length === 0) {
    return "(no config keys)"
  }
  return entries
    .filter((entry) => entry.settable)
    .map((entry) => {
      const values = entry.allowed_values && entry.allowed_values.length > 0
        ? ` values=${entry.allowed_values.join("|")}`
        : ""
      const unset = entry.unsettable ? " unset" : ""
      return `${entry.path} (${entry.value_type}; ${entry.status}; ${entry.effect}${unset}${values})`
    })
    .join("\n")
}

async function showUserConfig(deps: ConfigCommandHandlerDeps): Promise<void> {
  if (!deps.getUserConfig) {
    deps.flashFooter("user config is unavailable in this build", "error")
    return
  }
  const payload = await deps.getUserConfig()
  deps.appendNotice(`config path: ${payload.path}\n${JSON.stringify(payload.config, null, 2)}`)
  deps.flashFooter(`config loaded from ${payload.path}`, "info")
}

async function showUserConfigPath(deps: ConfigCommandHandlerDeps): Promise<void> {
  if (!deps.getUserConfig) {
    deps.flashFooter("user config is unavailable in this build", "error")
    return
  }
  const payload = await deps.getUserConfig()
  deps.appendNotice(payload.path)
  deps.flashFooter(`config path: ${payload.path}`, "info")
}

async function listUserConfigKeys(deps: ConfigCommandHandlerDeps): Promise<void> {
  if (!deps.getUserConfigSchema) {
    deps.flashFooter("user config schema is unavailable in this build", "error")
    return
  }
  const payload = await deps.getUserConfigSchema()
  const entries = visibleUserConfigEntries(payload.entries)
  deps.appendNotice(formatConfigSchemaKeys(entries))
  deps.flashFooter(`listed ${entries.length} config key${entries.length === 1 ? "" : "s"}`, "info")
}

async function showUserConfigSchema(deps: ConfigCommandHandlerDeps): Promise<void> {
  if (!deps.getUserConfigSchema) {
    deps.flashFooter("user config schema is unavailable in this build", "error")
    return
  }
  const payload = await deps.getUserConfigSchema()
  deps.appendNotice(JSON.stringify(visibleUserConfigEntries(payload.entries), null, 2))
  deps.flashFooter(`listed ${payload.entries.length} config schema entr${payload.entries.length === 1 ? "y" : "ies"}`, "info")
}

async function setUserConfigValue(
  deps: ConfigCommandHandlerDeps,
  keyPath: string | undefined,
  rest: string[],
): Promise<void> {
  if (!deps.setUserConfigValue) {
    deps.flashFooter("user config updates are unavailable in this build", "error")
    return
  }
  const value = rest.join(" ").trim()
  if (!keyPath || !value) {
    deps.flashFooter("usage: /config set <path> <value>", "error")
    return
  }
  const payload = await deps.setUserConfigValue(keyPath, value)
  appendUserConfigEffects(deps, payload)
  deps.flashFooter(`config ${keyPath} set to ${value}`, "info")
}

async function unsetUserConfigValue(
  deps: ConfigCommandHandlerDeps,
  keyPath: string | undefined,
): Promise<void> {
  if (!deps.unsetUserConfigValue) {
    deps.flashFooter("user config updates are unavailable in this build", "error")
    return
  }
  if (!keyPath) {
    deps.flashFooter("usage: /config unset <path>", "error")
    return
  }
  const payload = await deps.unsetUserConfigValue(keyPath)
  appendUserConfigEffects(deps, payload)
  deps.flashFooter(`config ${keyPath} unset`, "info")
}

async function setWorkspaceLiveSyncMode(
  deps: ConfigCommandHandlerDeps,
  modeValue: string | undefined,
  rest: string[],
): Promise<void> {
  if (!deps.setUserConfigValue) {
    deps.flashFooter("workspace live sync mode updates are unavailable in this build", "error")
    return
  }
  const mode = modeValue ? normalizeWorkspaceLiveSyncPolicy(modeValue) : null
  if (rest.length > 0 || !mode) {
    deps.flashFooter("usage: /config workspace-live-sync off|managed|tracked", "error")
    return
  }
  const payload = await deps.setUserConfigValue("providers.workspace_live_sync", mode)
  appendUserConfigEffects(deps, payload)
  deps.flashFooter(formatWorkspaceLiveSyncDefaultModeChangeMessage(mode), "info")
}

function normalizeWorkspaceLiveSyncPolicy(value: string): "off" | "managed" | "tracked" | null {
  if (value === "off" || value === "managed" || value === "tracked") return value
  return null
}

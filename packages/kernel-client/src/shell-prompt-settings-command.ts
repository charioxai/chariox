import {
  listPromptSettingsRequest,
  resetAllPromptSettingsRequest,
  resetPromptSettingRequest,
} from "./ipc-prompt-settings-requests.js"
import type { ShellCommandResult } from "./shell-core.js"

type PromptSetting = {
  id: string
  title: string
  current_sha256: string
  revision: number
  editable: boolean
  protected: boolean
  source: string
}

type ShellKernelClient = {
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isPromptSetting(value: unknown): value is PromptSetting {
  return isPlainRecord(value)
    && typeof value.id === "string"
    && value.id.length > 0
    && typeof value.current_sha256 === "string"
    && typeof value.revision === "number"
    && Number.isSafeInteger(value.revision)
    && value.revision >= 0
    && typeof value.editable === "boolean"
    && typeof value.protected === "boolean"
    && typeof value.source === "string"
}

function listed(response: Record<string, unknown>): PromptSetting[] {
  if (!isPlainRecord(response) || !Object.hasOwn(response, "PromptSettingsListed")) {
    throw new Error("kernel did not return prompt settings")
  }
  const payload = response.PromptSettingsListed
  if (!isPlainRecord(payload)) throw new Error("kernel did not return prompt settings")
  const settings = Object.hasOwn(payload, "settings") ? payload.settings : undefined
  if (!Array.isArray(settings) || !settings.every(isPromptSetting)) {
    throw new Error("kernel returned an invalid prompt settings catalog")
  }
  return settings
}

function resetResult(response: Record<string, unknown>): PromptSetting[] {
  if (!isPlainRecord(response)) {
    throw new Error("kernel did not return a reset result")
  }
  if (Object.hasOwn(response, "PromptSetting") && isPlainRecord(response.PromptSetting)) {
    const setting = Object.hasOwn(response.PromptSetting, "setting") ? response.PromptSetting.setting : undefined
    return isPromptSetting(setting) ? [setting] : []
  }
  if (Object.hasOwn(response, "PromptSettingsReset") && isPlainRecord(response.PromptSettingsReset)) {
    const settings = Object.hasOwn(response.PromptSettingsReset, "settings") ? response.PromptSettingsReset.settings : undefined
    return Array.isArray(settings) ? settings.filter(isPromptSetting) : []
  }
  throw new Error("kernel did not return a reset result")
}

export async function executePromptSettingsCommand(
  args: string[],
  client: ShellKernelClient,
): Promise<ShellCommandResult> {
  const [action = "list", ...rest] = Array.isArray(args) ? args : []
  const id = action === "reset" ? rest[0] : undefined
  const flags = action === "reset" ? rest.slice(1) : rest
  if (action === "list") {
    if (rest.length > 0) {
      return { ok: false, message: "usage: settings prompts list|reset <id> [--confirm]|reset-all [--confirm]" }
    }
    const settings = listed(await client.send(listPromptSettingsRequest()))
    return {
      ok: true,
      message: settings.map((setting) =>
        `${setting.id}  ${setting.source}${setting.editable ? "" : "  read-only"}${setting.protected ? "  protected" : ""}`,
      ).join("\n") || "no prompt settings",
      data: settings,
    }
  }
  if (action !== "reset" && action !== "reset-all") {
    return { ok: false, message: "usage: settings prompts list|reset <id> [--confirm]|reset-all [--confirm]" }
  }
  if (action === "reset" && (!id || id.startsWith("--"))) {
    return { ok: false, message: "usage: settings prompts reset <id> --confirm" }
  }
  if (flags.some((flag) => flag !== "--confirm")) {
    return { ok: false, message: "usage: settings prompts list|reset <id> [--confirm]|reset-all [--confirm]" }
  }
  const confirmed = flags.includes("--confirm")
  if (!confirmed) {
    return { ok: false, message: `reset requires --confirm (settings prompts ${action}${id ? ` ${id}` : ""} --confirm)` }
  }
  const settings = listed(await client.send(listPromptSettingsRequest()))
  if (action === "reset") {
    if (!id) return { ok: false, message: "usage: settings prompts reset <id> --confirm" }
    const setting = settings.find((candidate) => candidate.id === id)
    if (!setting) return { ok: false, message: `unknown prompt setting: ${id}` }
    if (!setting.editable && !setting.protected) return { ok: false, message: `prompt setting is not resettable: ${id}` }
    const result = resetResult(await client.send(resetPromptSettingRequest(id, setting.revision, setting.current_sha256)))
    return { ok: true, message: `reset ${result[0]?.id ?? id} to the bundled default`, data: result[0] }
  }
  const expected = Object.fromEntries(settings.map((setting) => [setting.id, {
    revision: setting.revision,
    sha256: setting.current_sha256,
  }]))
  const result = resetResult(await client.send(resetAllPromptSettingsRequest(expected)))
  return { ok: true, message: `reset ${result.length} prompt settings to bundled defaults`, data: result }
}

import type { AgentInstance } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

type SettingsAgent = Pick<AgentInstance,
  "id" | "session_id" | "agent_ref" | "alias" | "provider" | "model" | "effort" | "account_profile" |
  "execution_mode_override" | "permission_level_override" | "worktree_id" | "pending_profile"> & { readonly instructions?: unknown }
type SettingsApplies = "now" | "at_step_boundary" | "at_turn_end"

function describeSettings(agent: SettingsAgent, applies?: SettingsApplies) {
  return {
    agent: { id: agent.id, agent_ref: agent.agent_ref, alias: agent.alias },
    settings: {
      provider: agent.provider,
      model: agent.model,
      effort: agent.effort ?? null,
      account_profile: agent.account_profile ?? "default",
      mode: agent.execution_mode_override ?? null,
      permission: agent.permission_level_override ?? null,
      directory: agent.worktree_id,
      instructions: agent.instructions ?? null,
    },
    pending: agent.pending_profile ?? null,
    ...(applies == null ? {} : {
      status: applies === "at_turn_end"
        ? (agent.pending_profile ? "pending until this turn ends" : "applied when this turn ends")
        : applies === "at_step_boundary" ? "applied, continuing" : "applied",
    }),
  }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectOwnRecord(response: unknown, key: string): Record<string, unknown> {
  if (!isPlainRecord(response) || !Object.hasOwn(response, key) || !isPlainRecord(response[key])) {
    throw new Error(`Unexpected kernel response: expected ${key}`)
  }
  return response[key] as Record<string, unknown>
}

function nonBlankFlag(flags: Map<string, string | true>, name: string): string | undefined {
  if (!flags.has(name)) return undefined
  const value = String(flags.get(name) ?? "").trim()
  if (!value) throw new CommandFailure("usage", `${name} requires a non-empty value`)
  return value
}

/** Instructions are their own command: they apply from the next message, not like the other settings. */
async function setInstructions(
  instructions: string,
  { flags, positionals }: Pick<ReturnType<typeof parseArguments>, "flags" | "positionals">,
  send: SendRequest,
) {
  const other = [...flags.keys()].find(name => !["--instructions", "--clear-instructions", "--reason", "--session", "--kernel", "--socket", "--command-id"].includes(name))
  if (other || (instructions && flags.has("--clear-instructions"))) {
    throw new CommandFailure("usage", `change the instructions alone, without ${other ?? "--clear-instructions"}`)
  }
  const read = async () => expectOwnRecord(expectOwnRecord(await send({
    GetAgentSettings: { session_id: flags.get("--session"), agent: positionals[0] },
  }), "AgentSettings"), "agent") as unknown as SettingsAgent
  const agent = await read()
  expectOwnRecord(await send({ UpdateAgentConfig: { session_id: agent.session_id, agent_id: agent.id, instructions, reason: flags.get("--reason") } }), "AgentConfigUpdated")
  return { ...describeSettings(await read()), status: "applies from the next message" }
}

async function runAgentSettings(
  set: boolean,
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const flag = (name: string) => flags.get(name) as string | undefined
  const provider = nonBlankFlag(flags, "--provider")
  const accountProfile = nonBlankFlag(flags, "--account-profile")
  const model = nonBlankFlag(flags, "--model")
  const effort = nonBlankFlag(flags, "--effort")
  const clearEffort = flags.has("--clear-effort")
  const instructions = nonBlankFlag(flags, "--instructions") ?? (flags.has("--clear-instructions") ? "" : undefined)
  if (instructions !== undefined) return setInstructions(instructions, { flags, positionals }, send)
  if (set && (!provider && !accountProfile && !model && !effort && !clearEffort)) {
    throw new CommandFailure("usage", "choose a provider, account profile, model, effort or instructions to change")
  }
  if (effort && clearEffort) throw new CommandFailure("usage", "choose --effort or --clear-effort")

  const settingsPayload = expectOwnRecord(await send({
    GetAgentSettings: { session_id: flag("--session"), agent: positionals[0] },
  }), "AgentSettings")
  const agent = expectOwnRecord(settingsPayload, "agent") as unknown as SettingsAgent
  if (!set) return describeSettings(agent)
  const request = {
    session_id: agent.session_id,
    agent_id: agent.id,
    provider,
    account_profile: accountProfile,
    model,
    effort,
    clear_effort: clearEffort,
    reason: flag("--reason"),
  }
  const operation = flags.has("--at-turn-end") ? "UpdateAgentProfileAtTurnEnd" : "UpdateAgentProfile"
  const updatedPayload = expectOwnRecord(await send({ [operation]: request }), "AgentProfileUpdated")
  const updatedAgent = expectOwnRecord(updatedPayload, "agent") as unknown as AgentInstance
  const applies = updatedPayload.applies as SettingsApplies | undefined
  return describeSettings(updatedAgent, applies ?? "now")
}

export async function runAgentSettingsCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "agent" || argv[1] !== "settings") return false
  const set = argv[2] === "set"
  const command = set ? "agent settings set" : "agent settings"
  const args = argv.slice(2)
  if (wantsHelp(args)) {
    console.log(usageOf(command))
    return true
  }
  let kernel: string | undefined
  try {
    const parsed = parseArguments(command, set ? args.slice(1) : args)
    const { flags } = parsed
    kernel = flags.get("--kernel") as string | undefined
    const socket = flags.get("--socket") as string | undefined
    const commandId = flags.get("--command-id") as string | undefined
    const result = await withAgentKernel({ kernel, socket, commandId }, send => runAgentSettings(set, parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

import type { AgentInstance, AgentUsageSnapshot, ProviderUsageAccount } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

type ResolvedAgent = Pick<AgentInstance, "id" | "session_id" | "agent_ref" | "alias">

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

function nonBlankFlag(flags: Map<string, string | true>, name: string): string | undefined {
  const value = flags.get(name) as string | undefined
  if (value !== undefined && !value.trim()) {
    throw new CommandFailure("usage", `${name} must not be empty`)
  }
  return value
}

export async function runUsageRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const accountsOnly = flags.has("--accounts")
  const agentFlag = nonBlankFlag(flags, "--agent")
  const sessionId = nonBlankFlag(flags, "--session")
  const positional = positionals[0]
  if (positional !== undefined && !positional.trim()) {
    throw new CommandFailure("usage", "agent target must not be empty")
  }
  if (accountsOnly && (agentFlag !== undefined || positional !== undefined)) {
    throw new CommandFailure("usage", "choose --accounts or an agent, not both")
  }
  if (agentFlag !== undefined && positional !== undefined) {
    throw new CommandFailure("usage", "pass the agent once, either as --agent or as a positional argument")
  }
  const target = agentFlag ?? positional
  if (!target || accountsOnly) {
    const response = await send({ GetProviderUsageSnapshot: {} })
    const snapshot = ownRecord(response, "ProviderUsageSnapshot")
    if (!snapshot || !Object.hasOwn(snapshot, "accounts") || !Array.isArray(snapshot.accounts)) {
      throw new CommandFailure("kernel_error", "the machine returned an unexpected provider usage snapshot")
    }
    return { accounts: snapshot.accounts as ProviderUsageAccount[] }
  }
  const settingsResponse = await send({
    GetAgentSettings: {
      session_id: sessionId,
      agent: target,
    },
  })
  const settings = ownRecord(settingsResponse, "AgentSettings")
  const agentRecord = ownRecord(settings, "agent")
  if (
    !agentRecord
    || typeof agentRecord.id !== "string" || !agentRecord.id.trim()
    || typeof agentRecord.session_id !== "string" || !agentRecord.session_id.trim()
  ) {
    throw new CommandFailure("kernel_error", "the machine returned an unexpected agent settings response")
  }
  const agent = agentRecord as unknown as ResolvedAgent
  const response = await send({
    GetAgentUsageSnapshot: { session_id: agent.session_id, agent_id: agent.id },
  })
  const usageEnvelope = ownRecord(response, "AgentUsageSnapshot")
  const usageSnapshot = ownRecord(usageEnvelope, "snapshot")
  if (!usageSnapshot) {
    throw new CommandFailure("kernel_error", "the machine returned an unexpected agent usage snapshot")
  }
  return {
    agent: { id: agent.id, agent_ref: agent.agent_ref, alias: agent.alias },
    usage: usageSnapshot as unknown as AgentUsageSnapshot,
  }
}

export async function runUsageCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "usage") return false
  const args = argv.slice(1)
  if (wantsHelp(args)) {
    console.log(usageOf("usage"))
    return true
  }
  let kernel: string | undefined
  try {
    const parsed = parseArguments("usage", args)
    const { flags } = parsed
    kernel = nonBlankFlag(flags, "--kernel")
    const socket = nonBlankFlag(flags, "--socket")
    const result = await withAgentKernel({ kernel, socket }, send => runUsageRequest(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

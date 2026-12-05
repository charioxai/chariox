import type { AgentInstance, AgentUsageSnapshot, ProviderUsageAccount } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

type ResolvedAgent = Pick<AgentInstance, "id" | "session_id" | "agent_ref" | "alias">

export async function runUsageRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const flag = (name: string) => flags.get(name) as string | undefined
  const accountsOnly = flags.has("--accounts")
  const agentFlag = flag("--agent")
  const positional = positionals[0]
  if (accountsOnly && (agentFlag || positional)) {
    throw new CommandFailure("usage", "choose --accounts or an agent, not both")
  }
  if (agentFlag && positional) {
    throw new CommandFailure("usage", "pass the agent once, either as --agent or as a positional argument")
  }
  const target = agentFlag ?? positional
  if (!target || accountsOnly) {
    const response = await send({ GetProviderUsageSnapshot: {} }) as {
      ProviderUsageSnapshot: { accounts: ProviderUsageAccount[] }
    }
    return { accounts: response.ProviderUsageSnapshot.accounts }
  }
  const { AgentSettings: { agent } } = await send({
    GetAgentSettings: {
      session_id: flag("--session"),
      agent: target === "self" ? undefined : target,
    },
  }) as { AgentSettings: { agent: ResolvedAgent } }
  const response = await send({
    GetAgentUsageSnapshot: { session_id: agent.session_id, agent_id: agent.id },
  }) as { AgentUsageSnapshot: { snapshot: AgentUsageSnapshot } }
  return {
    agent: { id: agent.id, agent_ref: agent.agent_ref, alias: agent.alias },
    usage: response.AgentUsageSnapshot.snapshot,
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
    kernel = flags.get("--kernel") as string | undefined
    const socket = flags.get("--socket") as string | undefined
    const result = await withAgentKernel({ kernel, socket }, send => runUsageRequest(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

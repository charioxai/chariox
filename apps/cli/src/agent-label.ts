import type { AgentInstance, SliceRecord } from "./cli-types.js"

export function formatAgentLabel(agent: AgentInstance | null | undefined) {
  if (!agent) {
    return ""
  }
  const meta = Boolean(agent.meta_mode)
  return `${agent.alias || agent.agent_ref}${meta ? " [Meta mode]" : ""}`
}

export function formatAgentLocationLabel(
  agent: AgentInstance | null | undefined,
  slices: readonly SliceRecord[],
): string | null {
  const remote = agent?.remote_execution
  if (!remote) {
    return null
  }
  const workerKernelId = typeof remote.worker_kernel_id === "string" && remote.worker_kernel_id.length > 0
    ? remote.worker_kernel_id
    : null
  const workerMachineId = typeof remote.worker_machine_id === "string" && remote.worker_machine_id.length > 0
    ? remote.worker_machine_id
    : null
  const slice = slices.find((candidate) => agent ? candidate.agent_ids?.includes(agent.id) : false)
    ?? slices.find((candidate) =>
      (workerKernelId !== null && (candidate.worker_kernel_id === workerKernelId || candidate.worker_kernel_ref === workerKernelId))
      || (workerMachineId !== null && candidate.worker_machine_id === workerMachineId),
    )
  if (slice) {
    return `slice:${slice.name || slice.id}`
  }
  return `remote:${workerKernelId ?? remote.worker_kernel_id}`
}

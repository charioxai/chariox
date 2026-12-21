// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type ProviderRunRecoveryInput = {
  readonly agentId: string
  readonly agentRef: string
  readonly agentStatus?: string | null
  readonly isProcessing?: boolean | null
  readonly remoteKind?: string | null
  readonly workerMachineId?: string | null
  readonly activeWorkerProviderRunId?: string | null
  readonly activeProviderRunId?: string | null
  readonly activeProviderRunAgentId?: string | null
}

export function providerRunRecoveryActions(input: ProviderRunRecoveryInput): string[] {
  const agentId = input.agentId.trim()
  const sessionRunId = input.activeProviderRunId?.trim()
  const sessionRunAgentId = input.activeProviderRunAgentId?.trim()
  const workerRunId = input.activeWorkerProviderRunId?.trim()
  if (sessionRunId && (!sessionRunAgentId || sessionRunAgentId !== agentId)) {
    const agent = concreteRecoveryRef(input.agentRef) || "that agent"
    return [
      `run /kernel health and /provider processes; export a debug bundle, then close or relaunch the mismatched provider run before sending more prompts to ${agent}`,
    ]
  }
  const status = input.agentStatus?.trim().toLowerCase()
  const remoteKind = input.remoteKind?.trim().toLowerCase() ?? ""
  if (remoteKind && remoteKind !== "local" && (status === "working" || input.isProcessing === true) && !workerRunId) {
    const worker = concreteRecoveryRef(input.workerMachineId)
    return [
      worker
        ? `run /kernel remote-runtime and /machine kernels ${worker}; reconnect or relaunch the remote/slice worker before sending prompts to that remote/slice agent if no active worker run appears`
        : "run /kernel remote-runtime, identify the affected worker machine, then reconnect or relaunch the remote/slice worker before sending prompts to that remote/slice agent",
    ]
  }
  return []
}

export function remoteWorkerProviderRunRecoveryAction(agentRef?: string | null, workerMachineId?: string | null): string {
  const agent = concreteRecoveryRef(agentRef)
  const worker = concreteRecoveryRef(workerMachineId)
  if (agent) {
    return `run /kernel remote-runtime; run /agent inspect ${agent}${worker ? `; run /machine kernels ${worker}` : ""}; reconnect or relaunch the remote/slice worker before sending prompts to that remote/slice agent`
  }
  if (worker) {
    return `run /kernel remote-runtime; run /machine kernels ${worker}; identify the affected remote/slice agent before sending prompts to it`
  }
  return "run /kernel remote-runtime; identify the affected remote/slice agent and worker before sending prompts to that agent"
}

function concreteRecoveryRef(value?: string | null): string {
  const trimmed = value?.trim() ?? ""
  return trimmed && !trimmed.startsWith("<") ? trimmed : ""
}

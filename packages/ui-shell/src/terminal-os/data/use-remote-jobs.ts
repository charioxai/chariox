// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useContext, useEffect } from "react"
import { remoteJobPolicyResource, readRemoteJobPolicy, type AgentRef, type KernelId, type Navigator, type OffloadPolicy, type RemoteJobScope } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { RemoteJobsContext, type RemoteJobsHost } from "./remote-jobs-context.js"
import { useResource } from "./use-resource.js"
import { useAction, useOptimisticResourceAction } from "./use-action.js"

export { RemoteJobsContext, type RemoteJobsHost }

export function useRemoteJobPolicy(navigator: Navigator, kernelId: KernelId, scope: RemoteJobScope) {
  const host = useContext(RemoteJobsContext)
  const store = useDataStore()
  const view = useResource(remoteJobPolicyResource, kernelId, scope)
  const params = { session_id: scope.sessionId, ...(scope.agentId ? { agent_id: scope.agentId } : {}), ...(scope.project ? { project: true } : {}) }
  const action = useOptimisticResourceAction("remote-jobs.policy", {
    resource: remoteJobPolicyResource,
    kernel: kernelId,
    params: scope,
    predict: (previous, policy: OffloadPolicy | null) => previous ? {
      policy,
      effective_policy: policy ?? previous.inherited_policy,
      inherited_policy: previous.inherited_policy,
      source: (policy === null ? (scope.agentId ? "session" : "project") : (scope.agentId ? "agent" : scope.project ? "project" : "session")) as "project" | "session" | "agent",
    } : undefined,
    send: async (policy: OffloadPolicy | null) => {
      if (!host) throw Error("Remote placement is unavailable.")
      const reply = await navigator.requestKernel(kernelId, { SetRemoteJobPolicy: { ...params, policy } })
      const value = readRemoteJobPolicy((reply.RemoteJobPolicy as { result?: unknown } | undefined)?.result)
      if (!value) throw Error("The machine did not confirm the remote job setting.")
      return value
    },
    failureMessage: "Couldn’t update remote job setting",
    failureDetails: previous => ({
      machineName: navigator.kernels?.get().byId[kernelId]?.name,
      revertedTo: previous ? (previous.policy === null ? "Inherited" : previous.policy === "off" ? "Off" : previous.policy === "when_busy" ? "When busy" : "Always heavy") : undefined,
    }),
  })
  useEffect(() => {
    if (!host) return
    let live = true
    // A setting changes only when a person sets it: a minute keeps another viewer's change in reach without a request every five seconds.
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      const reply = await navigator.requestKernel(kernelId, { GetRemoteJobPolicy: params })
      const value = readRemoteJobPolicy((reply.RemoteJobPolicy as { result?: unknown } | undefined)?.result)
      if (!value) throw Error("The machine did not answer with its remote job setting.")
      if (live && current()) store.put(remoteJobPolicyResource, kernelId, scope, value)
    }, { intervalMs: 60_000 })
    return () => { live = false; stop() }
  }, [host, navigator, store, kernelId, scope.sessionId, scope.agentId, scope.project])
  return { available: host !== null, value: view.state === "data" ? view.data : null, run: action.run }
}

export function useSessionProcessActions(navigator: Navigator, agent: AgentRef) {
  const host = useContext(RemoteJobsContext)
  const remote = useAction("remote-jobs.start", async (processId: string) => {
    if (!host) throw Error("Remote placement is unavailable.")
    await host.start(agent, processId)
  }, { failureMessage: "Couldn’t move that command to a VM" })
  const stop = useAction("remote-jobs.stop", async (processId: string) => {
    const reply = await navigator.requestKernel(agent.kernelId, { StopSessionProcesses: { session_id: agent.sessionId, target: { kind: "process", process_id: processId } } })
    if (!reply.SessionProcessesStopped) throw Error("The machine did not confirm the stop.")
  }, { failureMessage: "Couldn’t stop that command" })
  return { remote, stop, available: host !== null }
}

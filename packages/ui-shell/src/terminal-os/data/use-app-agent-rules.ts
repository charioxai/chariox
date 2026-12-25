// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1769: changes what agents may do in an App. A switch is predicted in the App's own record, so its row says the same at once.
import { useEffect, useMemo, useRef } from "react"
import { endAppAgentExceptionRequest, listAppAgentRulesRequest, setAppAgentSwitchRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentException, AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import type { AppInstallationRecord, KernelId, Navigator } from "@chariox/terminal-domain"
import { appAgentExceptionsFromReply, appAgentExceptionsResource } from "@chariox/terminal-domain/dist/data/app-agent-rules-resource.js"
import { appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import { useDataStore } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

const noExceptions: readonly AppAgentException[] = Object.freeze([])

export function useAppAgentRules(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, installationId: string) {
  const store = useDataStore()
  const params = useMemo(() => ({ installationId }), [installationId])
  const exceptions = useResource(appAgentExceptionsResource, kernelId, params)
  const ask = async (request: Parameters<Navigator["requestKernel"]>[1]) => {
    const next = appAgentExceptionsFromReply(await navigator.requestKernel(kernelId, request))
    if (!next) throw Error("The machine did not confirm the change.")
    return next
  }
  const setSwitch = useOptimisticMultiResourceAction<readonly AppInstallationRecord[], undefined, [string, AppAgentSwitch]>("app-agent-switch.set", {
    resource: appInstallationsResource,
    target: () => ({ kernel: kernelId, params: undefined }),
    itemKey: group => `${installationId}:${group}`,
    predict: (previous, group, value) => previous?.map(app => app.installationId !== installationId ? app : { ...app, agentGroups: app.agentGroups.map(entry => entry.id === group ? { ...entry, value } : entry) }),
    // The App's record follows on its feed; the answer brings the exceptions that are left.
    send: async (group, value) => { store.put(appAgentExceptionsResource, kernelId, params, await ask(setAppAgentSwitchRequest(installationId, group, value))) },
    reflected: (confirmed, group, value) => confirmed?.find(app => app.installationId === installationId)?.agentGroups.find(entry => entry.id === group)?.value === value,
    failureMessage: "Couldn’t change what agents may do",
  })
  const endException = useOptimisticMultiResourceAction<readonly AppAgentException[], { readonly installationId: string }, [string]>("app-agent-exception.end", {
    resource: appAgentExceptionsResource,
    target: () => ({ kernel: kernelId, params }),
    itemKey: exceptionId => exceptionId,
    predict: (previous, exceptionId) => previous?.filter(exception => exception.exception_id !== exceptionId),
    send: exceptionId => ask(endAppAgentExceptionRequest(installationId, exceptionId)),
    failureMessage: "Couldn’t remove the exception",
  })
  const fence = useRef(endException.fence)
  fence.current = endException.fence
  useEffect(() => {
    let live = true
    const current = fence.current(kernelId, params)
    navigator.requestKernel(kernelId, listAppAgentRulesRequest(installationId)).then(reply => {
      const listed = appAgentExceptionsFromReply(reply)
      if (listed && live && current()) store.put(appAgentExceptionsResource, kernelId, params, listed)
    }, () => {})
    return () => { live = false }
  }, [navigator, kernelId, installationId, store, params])
  return { exceptions: exceptions.state === "data" ? exceptions.data : noExceptions, setSwitch: setSwitch.run, endException: endException.run }
}

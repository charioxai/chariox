// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1473: the kept Always/Deny answers of an App's first-use card, read when Settings > Apps shows the App and revoked from there.
import { useEffect, useMemo, useRef } from "react"
import { listAppAgentPermissionsRequest, revokeAppAgentPermissionRequest, setAppAgentPermissionRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentPermission, KernelId, Navigator } from "@chariox/terminal-domain"
import { appAgentPermissionsFromReply, appAgentPermissionsResource } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { useDataStore } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

const noPermissions: readonly AppAgentPermission[] = Object.freeze([])

export function useAppAgentPermissions(navigator: Pick<Navigator, "requestKernel"> | undefined, kernelId: KernelId, installationId: string) {
  const store = useDataStore()
  const params = useMemo(() => ({ installationId }), [installationId])
  const view = useResource(appAgentPermissionsResource, kernelId, params)
  // One prediction per agent: two Revokes in flight compose, and each settles on its own reply.
  const revoke = useOptimisticMultiResourceAction("app-agent-permission.revoke", {
    resource: appAgentPermissionsResource,
    target: (_agentId: string) => ({ kernel: kernelId, params }),
    itemKey: (agentId: string) => agentId,
    predict: (previous, agentId: string) => previous?.filter(permission => permission.agentId !== agentId),
    send: async (agentId: string) => {
      if (!navigator) throw Error("This machine cannot change App permissions here.")
      const permissions = appAgentPermissionsFromReply(await navigator.requestKernel(kernelId, revokeAppAgentPermissionRequest(installationId, agentId)))
      if (!permissions) throw Error("The machine did not confirm the change.")
      return permissions
    },
    failureMessage: "Couldn’t revoke the App’s permission",
  })
  const fence = useRef(revoke.fence)
  fence.current = revoke.fence
  useEffect(() => {
    if (!navigator) return
    let live = true
    const current = fence.current(kernelId, params)
    // A kernel older than local protocol 1042 refuses the request as unknown: the App then shows no section, and nothing is said.
    navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId)).then(reply => {
      const permissions = appAgentPermissionsFromReply(reply)
      if (permissions && live && current()) store.put(appAgentPermissionsResource, kernelId, params, permissions)
    }, () => {})
    return () => { live = false }
  }, [navigator, kernelId, installationId, store, params])
  return { permissions: view.state === "data" ? view.data : noPermissions, revoke: revoke.run }
}

/** Reads agent IDs already granted permanent ("always") permission for an App on a machine. */
export async function readAllowedAppAgentIds(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  installationId: string,
): Promise<ReadonlySet<string>> {
  const reply = await navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId))
  const kept = appAgentPermissionsFromReply(reply)
  return new Set(kept?.filter(entry => entry.decision === "always").map(entry => entry.agentId))
}

/** Persists an "always" permission for an App to reach one agent and returns the raw kernel reply for refusal checks. */
export function grantAppAgentPermission(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  installationId: string,
  agentId: string,
  elsewhere?: { readonly machineId: string; readonly agentLabel: string },
): Promise<unknown> {
  return navigator.requestKernel(kernelId, setAppAgentPermissionRequest(installationId, agentId, "always", elsewhere))
}

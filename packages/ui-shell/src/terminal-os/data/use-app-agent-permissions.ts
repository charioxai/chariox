// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1473: the kept Always/Deny answers of an App's first-use card, read when Settings > Apps shows the App and revoked from there.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { listAppAgentPermissionsRequest, revokeAppAgentPermissionRequest, setAppAgentPermissionRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentPermission, KernelId, Navigator } from "@chariox/terminal-domain"
import { appAgentPermissionsFromReply, appAgentPermissionsResource } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { useDataStore } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

const noPermissions: readonly AppAgentPermission[] = Object.freeze([])
const refusedFor = (reply: unknown) => (reply as { readonly AppRequestFailed?: { readonly code?: unknown } } | null)?.AppRequestFailed?.code

export type AppAgentPermissionAllowResult = "saved" | "unauthorized" | "failed"

export function useAppAgentPermissions(navigator: Pick<Navigator, "requestKernel"> | undefined, kernelId: KernelId, installationId: string) {
  const store = useDataStore()
  const params = useMemo(() => ({ installationId }), [installationId])
  const view = useResource(appAgentPermissionsResource, kernelId, params)
  const resourceKey = `${kernelId}\0${installationId}`
  const [settledKey, setSettledKey] = useState<string | null>(null)
  const writeGen = useRef(0)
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
  const allow = useCallback(async (
    agentId: string,
    elsewhere?: { readonly machineId: string; readonly agentLabel: string },
  ): Promise<AppAgentPermissionAllowResult> => {
    if (!navigator) return "failed"
    try {
      const reply = await navigator.requestKernel(kernelId, setAppAgentPermissionRequest(installationId, agentId, "always", elsewhere))
      const permissions = appAgentPermissionsFromReply(reply)
      if (permissions) {
        writeGen.current += 1
        store.put(appAgentPermissionsResource, kernelId, params, permissions)
        return "saved"
      }
      if (elsewhere && refusedFor(reply) === "unauthorized") return "unauthorized"
      return "failed"
    } catch {
      return "failed"
    }
  }, [navigator, kernelId, installationId, store, params])
  const fence = useRef(revoke.fence)
  fence.current = revoke.fence
  useEffect(() => {
    if (!navigator) return
    let live = true
    const gen = writeGen.current
    const current = fence.current(kernelId, params)
    // A kernel older than local protocol 1042 refuses the request as unknown: the App then shows no section, and nothing is said.
    navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId)).then(reply => {
      const permissions = appAgentPermissionsFromReply(reply)
      if (permissions && live && current() && writeGen.current === gen) store.put(appAgentPermissionsResource, kernelId, params, permissions)
      if (live) setSettledKey(resourceKey)
    }, () => { if (live) setSettledKey(resourceKey) })
    return () => { live = false }
  }, [navigator, kernelId, installationId, store, params, resourceKey])
  return {
    permissions: view.state === "data" ? view.data : noPermissions,
    ready: view.state === "data" || settledKey === resourceKey || !navigator,
    allow,
    revoke: revoke.run,
  }
}

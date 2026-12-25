// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1473: the kept Always/Deny answers of an App's first-use card, read when Settings > Apps shows the App and revoked from there.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { listAppAgentPermissionsRequest, revokeAppAgentPermissionRequest, setAppAgentPermissionRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentPermission, DataStore, KernelId, Navigator } from "@chariox/terminal-domain"
import { appAgentPermissionsFromReply, appAgentPermissionsResource } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { useDataStore } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

const noPermissions: readonly AppAgentPermission[] = Object.freeze([])
const refusedFor = (reply: unknown) => (reply as { readonly AppRequestFailed?: { readonly code?: unknown } } | null)?.AppRequestFailed?.code
const writeGenerations = new WeakMap<DataStore, Map<string, number>>()

function readWriteGen(store: DataStore, key: string): number {
  return writeGenerations.get(store)?.get(key) ?? 0
}

function bumpWriteGen(store: DataStore, key: string): void {
  let perStore = writeGenerations.get(store)
  if (!perStore) {
    perStore = new Map()
    writeGenerations.set(store, perStore)
  }
  perStore.set(key, (perStore.get(key) ?? 0) + 1)
}

export type AppAgentPermissionAllowResult = "saved" | "unauthorized" | "failed"

export function useAppAgentPermissions(navigator: Pick<Navigator, "requestKernel"> | undefined, kernelId: KernelId, installationId: string) {
  const store = useDataStore()
  const params = useMemo(() => ({ installationId }), [installationId])
  const view = useResource(appAgentPermissionsResource, kernelId, params)
  const resourceKey = `${kernelId}\0${installationId}`
  const [settled, setSettled] = useState<{ readonly key: string; readonly fresh: boolean } | null>(null)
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
      bumpWriteGen(store, resourceKey)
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
        bumpWriteGen(store, resourceKey)
        store.put(appAgentPermissionsResource, kernelId, params, permissions)
        setSettled({ key: resourceKey, fresh: true })
        return "saved"
      }
      if (elsewhere && refusedFor(reply) === "unauthorized") return "unauthorized"
      return "failed"
    } catch {
      return "failed"
    }
  }, [navigator, kernelId, installationId, store, params, resourceKey])
  const fence = useRef(revoke.fence)
  fence.current = revoke.fence
  useEffect(() => {
    if (!navigator) return
    let live = true
    const gen = readWriteGen(store, resourceKey)
    const current = fence.current(kernelId, params)
    // A kernel older than local protocol 1042 refuses the request as unknown: the App then shows no section, and nothing is said.
    navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId)).then(reply => {
      if (!live) return
      if (readWriteGen(store, resourceKey) !== gen) {
        setSettled({ key: resourceKey, fresh: true })
        return
      }
      const permissions = appAgentPermissionsFromReply(reply)
      if (permissions && current()) store.put(appAgentPermissionsResource, kernelId, params, permissions)
      setSettled({ key: resourceKey, fresh: permissions !== undefined })
    }, () => {
      if (!live) return
      setSettled({ key: resourceKey, fresh: readWriteGen(store, resourceKey) !== gen })
    })
    return () => { live = false }
  }, [navigator, kernelId, installationId, store, params, resourceKey])
  const permissions = view.state === "data" ? view.data : noPermissions
  const freshPermissions = !navigator
    ? noPermissions
    : settled?.key === resourceKey
      ? (settled.fresh && view.state === "data" ? view.data : noPermissions)
      : null
  return {
    permissions,
    freshPermissions,
    allow,
    revoke: revoke.run,
  }
}

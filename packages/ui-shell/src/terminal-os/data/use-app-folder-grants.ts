// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hook for FILES-FOLDER-01 owner folder grants: reads remembered grant state via `useOptionalResource`
// and sends owner-only list/approve/decline/revoke commands strictly via `useAction` (zero polling, no browser upload chooser).
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  createOptimisticResourceController,
  type AppFolderAccessMode,
  type AppFolderGrant,
  type AppFolderGrantsState,
  type DataStore,
  type KernelId,
  type Navigator,
  type OptimisticResourceController,
} from "@chariox/terminal-domain"
import { appFolderGrantsResource } from "@chariox/terminal-domain/dist/data/app-folder-grants-resource.js"

import { reportUiError } from "../ui-error.js"
import { formatRollbackReason, useAction } from "./use-action.js"
import { useActionFailureNotice, useOptionalDataStore } from "./data-context.js"
import { useOptionalResource } from "./use-resource.js"

export const emptyAppFolderGrantsState: AppFolderGrantsState = Object.freeze({
  grants: [],
  pendingRequests: [],
})

const isRecord = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

// Module-scoped monotonic revision fence keyed by `(kernelId, installationId)` so closing a panel
// while a list read is in flight and revoking/granting in a reopened panel can never resurrect stale state.
const folderGrantMutationRevisions = new Map<string, number>()
// Per-store optimistic controllers keyed by `(kernelId, installationId)` so concurrent revokes/declines compose and fence polls.
const folderGrantControllers = new WeakMap<DataStore, Map<string, OptimisticResourceController>>()

function revisionKey(kernelId: KernelId, installationId: string): string {
  return `${kernelId}\u0000${installationId}`
}

function controllerFor(store: DataStore, kernelId: KernelId, installationId: string): OptimisticResourceController {
  let byScope = folderGrantControllers.get(store)
  if (!byScope) {
    byScope = new Map()
    folderGrantControllers.set(store, byScope)
  }
  const key = revisionKey(kernelId, installationId)
  let controller = byScope.get(key)
  if (!controller) {
    controller = createOptimisticResourceController()
    byScope.set(key, controller)
  }
  return controller
}

function readMutationRevision(kernelId: KernelId, installationId: string): number {
  return folderGrantMutationRevisions.get(revisionKey(kernelId, installationId)) ?? 0
}

function bumpMutationRevision(kernelId: KernelId, installationId: string): number {
  const key = revisionKey(kernelId, installationId)
  const next = (folderGrantMutationRevisions.get(key) ?? 0) + 1
  folderGrantMutationRevisions.set(key, next)
  return next
}

function readFailureMessage(failure: Record<string, unknown>, fallback: string): string {
  const message = typeof failure.message === "string" && failure.message.trim() ? failure.message.trim() : null
  const code = typeof failure.code === "string" && failure.code.trim() ? failure.code.trim() : null
  if (message) return code ? `${message} (${code})` : message
  if (code) return `${fallback} (${code})`
  return fallback
}

function requireSuccessVariant(
  response: unknown,
  variant: "AppFolderGrantsListed" | "AppFolderGranted" | "AppFolderRequestDeclined" | "AppFolderGrantRevoked",
  fallbackMessage: string,
): Record<string, unknown> {
  if (!isRecord(response)) throw new Error(fallbackMessage)
  if (isRecord(response.AppRequestFailed)) {
    throw new Error(readFailureMessage(response.AppRequestFailed, fallbackMessage))
  }
  const body = response[variant]
  if (!isRecord(body)) throw new Error(fallbackMessage)
  return body
}

/** Validates an owner-entered kernel-local folder path (`~/...` or `/...`), refusing traversal and control chars. */
export function validateKernelFolderPath(rawPath: string): { readonly ok: true; readonly path: string } | { readonly ok: false; readonly reason: string } {
  const trimmed = rawPath.trim()
  if (!trimmed) return { ok: false, reason: "Enter a folder path on this machine." }
  if (/[\u0000-\u001F\u007F]/.test(trimmed)) return { ok: false, reason: "Folder path contains invalid characters." }
  if (!trimmed.startsWith("/") && !trimmed.startsWith("~/") && trimmed !== "~") {
    return { ok: false, reason: "Enter an absolute folder path (/...) or home path (~/...) on this machine." }
  }
  const normalized = trimmed.replaceAll("\\", "/")
  const segments = normalized.split("/")
  if (segments.some(segment => segment === "..")) {
    return { ok: false, reason: "Folder path cannot contain '..' traversal segments." }
  }
  return { ok: true, path: normalized.length > 1 ? normalized.replace(/\/+$/, "") : normalized }
}

function parseFolderGrantsPayload(response: unknown): AppFolderGrantsState | null {
  if (!isRecord(response) || isRecord(response.AppRequestFailed)) return null
  if (!isRecord(response.AppFolderGrantsListed)) return null
  const body = response.AppFolderGrantsListed
  if (!Array.isArray(body.grants)) return null
  const rawPending = body.pending_requests ?? body.pendingRequests
  if (rawPending !== undefined && !Array.isArray(rawPending)) return null
  const sanitized = appFolderGrantsResource.sanitize({
    grants: body.grants,
    pendingRequests: Array.isArray(rawPending) ? rawPending : [],
  })
  return sanitized
    ? { grants: sanitized.grants.filter(grant => grant.status !== "revoked"), pendingRequests: sanitized.pendingRequests }
    : null
}

function redactFolderLabel(path: string): string {
  const leaf = path.replaceAll("\\", "/").split("/").filter(Boolean).at(-1)
  return leaf && leaf !== "." && leaf !== ".." ? leaf : "Folder"
}

function parseGrantedBody(body: Record<string, unknown>, fallbackPath: string, fallbackMode: AppFolderAccessMode): AppFolderGrant | null {
  const grantRecord = isRecord(body.grant) ? body.grant : body
  const fallbackLabel = redactFolderLabel(fallbackPath)
  const sanitized = appFolderGrantsResource.sanitize({
    grants: [{
      grantId: grantRecord.grant_id ?? grantRecord.grantId,
      label: grantRecord.label ?? fallbackLabel,
      displayPath: grantRecord.display_path ?? grantRecord.displayPath ?? fallbackLabel,
      accessMode: grantRecord.mode ?? grantRecord.access_mode ?? grantRecord.accessMode ?? fallbackMode,
      status: grantRecord.status ?? "active",
      grantedAtMs: grantRecord.granted_at_ms ?? grantRecord.grantedAtMs ?? Date.now(),
      pinnedIdentityValid: grantRecord.pinned_identity_valid ?? grantRecord.pinnedIdentityValid ?? true,
    }],
    pendingRequests: [],
  })
  return sanitized?.grants[0] ?? null
}

export function useAppFolderGrants(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  installationId: string,
) {
  const store = useOptionalDataStore()
  const shellNotify = useActionFailureNotice()
  const params = useMemo(() => ({ installationId }), [installationId])
  const view = useOptionalResource(appFolderGrantsResource, installationId ? kernelId : null, params)
  const [error, setError] = useState<string | null>(null)
  const state = view.state === "data" ? view.data : emptyAppFolderGrantsState
  const stateRef = useRef(state)
  stateRef.current = state

  // Teardown invalidation: ignore in-flight list reads after panel unmount or target change.
  const mountedRef = useRef(true)
  const scopeRef = useRef({ kernelId, installationId })
  scopeRef.current = { kernelId, installationId }
  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [kernelId, installationId])

  const write = useCallback((next: AppFolderGrantsState) => {
    stateRef.current = next
    store?.put(appFolderGrantsResource, kernelId, params, next)
  }, [store, kernelId, params])

  // Apply confirmed mutation deltas against the CURRENT shared scoped store record (by ID),
  // never replacing the store from a closed panel's stale `stateRef`.
  const updateScoped = useCallback((
    targetKernel: KernelId,
    targetInstallation: string,
    updater: (current: AppFolderGrantsState) => AppFolderGrantsState,
  ) => {
    const targetParams = { installationId: targetInstallation }
    const liveCurrent = store?.confirmed(appFolderGrantsResource, targetKernel, targetParams) ?? stateRef.current
    const next = updater(liveCurrent)
    if (mountedRef.current && scopeRef.current.kernelId === targetKernel && scopeRef.current.installationId === targetInstallation) {
      stateRef.current = next
    }
    store?.put(appFolderGrantsResource, targetKernel, targetParams, next)
  }, [store])

  const refreshAction = useAction("app-folder.list", async () => {
    const capturedKernel = kernelId
    const capturedInstallation = installationId
    const startRevision = readMutationRevision(capturedKernel, capturedInstallation)
    const fresh = store ? controllerFor(store, capturedKernel, capturedInstallation).fence() : () => true
    try {
      const response = await navigator.requestKernel(capturedKernel, {
        ListAppFolderGrants: { installation_id: capturedInstallation },
      })
      if (!mountedRef.current) return
      if (scopeRef.current.kernelId !== capturedKernel || scopeRef.current.installationId !== capturedInstallation) return
      if (!fresh() || readMutationRevision(capturedKernel, capturedInstallation) !== startRevision) return
      const parsed = parseFolderGrantsPayload(response)
      if (parsed) write(parsed)
    } catch {
      // Background refresh keeps remembered state quiet (UI rule 1 & rule 6).
    }
  })

  const lastMutationErrorRef = useRef<unknown>(null)

  const approveAction = useAction("app-folder.approve", async ({
    operationId,
    kernelPath,
    accessMode,
  }: {
    readonly operationId?: string
    readonly kernelPath: string
    readonly accessMode: AppFolderAccessMode
  }): Promise<void> => {
    const capturedKernel = kernelId
    const capturedInstallation = installationId
    lastMutationErrorRef.current = null
    const checked = validateKernelFolderPath(kernelPath)
    if (!checked.ok) {
      const err = new Error(checked.reason)
      lastMutationErrorRef.current = err
      if (mountedRef.current) setError(checked.reason)
      throw err
    }
    if (mountedRef.current) setError(null)
    try {
      const response = await navigator.requestKernel(capturedKernel, {
        GrantAppFolder: {
          installation_id: capturedInstallation,
          ...(operationId ? { operation_id: operationId } : {}),
          path: checked.path,
          mode: accessMode,
        },
      })
      const body = requireSuccessVariant(response, "AppFolderGranted", "Could not approve folder access.")
      const created = parseGrantedBody(body, checked.path, accessMode)
      if (!created) throw new Error("The machine returned an invalid folder grant.")
      bumpMutationRevision(capturedKernel, capturedInstallation)
      updateScoped(capturedKernel, capturedInstallation, current => ({
        grants: [...current.grants.filter(grant => grant.grantId !== created.grantId), created],
        pendingRequests: operationId
          ? current.pendingRequests.filter(request => request.operationId !== operationId)
          : current.pendingRequests,
      }))
    } catch (caught) {
      lastMutationErrorRef.current = caught
      if (mountedRef.current) setError(caught instanceof Error ? caught.message : "Could not approve folder access.")
      throw caught
    }
  })

  const runOptimisticRemoval = useCallback(async (
    actionName: "app-folder.decline" | "app-folder.revoke",
    itemKey: string,
    fallbackMessage: string,
    rollbackSummary: string,
    removeFrom: (current: AppFolderGrantsState) => AppFolderGrantsState,
    sendRequest: (capturedKernel: KernelId, capturedInstallation: string) => Promise<void>,
  ): Promise<boolean> => {
    const capturedKernel = kernelId
    const capturedInstallation = installationId
    const targetParams = { installationId: capturedInstallation }
    lastMutationErrorRef.current = null
    if (mountedRef.current) setError(null)
    const sendConfirmed = async (): Promise<AppFolderGrantsState> => {
      await sendRequest(capturedKernel, capturedInstallation)
      bumpMutationRevision(capturedKernel, capturedInstallation)
      const confirmed = store?.confirmed(appFolderGrantsResource, capturedKernel, targetParams) ?? stateRef.current
      const next = removeFrom(confirmed)
      if (mountedRef.current && scopeRef.current.kernelId === capturedKernel && scopeRef.current.installationId === capturedInstallation) {
        stateRef.current = next
      }
      return next
    }
    try {
      if (store) {
        await controllerFor(store, capturedKernel, capturedInstallation).run({
          store,
          resource: appFolderGrantsResource,
          kernel: capturedKernel,
          params: targetParams,
          itemKey,
          predict: previous => (previous ? removeFrom(previous) : undefined),
          send: sendConfirmed,
        })
      } else {
        await sendConfirmed()
      }
      return true
    } catch (caught) {
      lastMutationErrorRef.current = caught
      reportUiError(actionName, caught)
      if (mountedRef.current) setError(caught instanceof Error ? caught.message : fallbackMessage)
      shellNotify?.(formatRollbackReason(rollbackSummary, caught))
      return false
    }
  }, [kernelId, installationId, store, shellNotify])

  const declineFolderRequest = useCallback((operationId: string): Promise<boolean> =>
    runOptimisticRemoval(
      "app-folder.decline",
      `decline:${operationId}`,
      "Could not decline folder request.",
      "Couldn’t decline folder request",
      current => ({
        grants: current.grants,
        pendingRequests: current.pendingRequests.filter(request => request.operationId !== operationId),
      }),
      async (capturedKernel, capturedInstallation) => {
        const response = await navigator.requestKernel(capturedKernel, {
          DeclineAppFolderRequest: { installation_id: capturedInstallation, operation_id: operationId },
        })
        requireSuccessVariant(response, "AppFolderRequestDeclined", "Could not decline folder request.")
      },
    ), [navigator, runOptimisticRemoval])

  const revokeFolderGrant = useCallback((grantId: string): Promise<boolean> =>
    runOptimisticRemoval(
      "app-folder.revoke",
      `revoke:${grantId}`,
      "Could not revoke folder grant.",
      "Couldn’t revoke folder grant",
      current => ({
        grants: current.grants.filter(grant => grant.grantId !== grantId),
        pendingRequests: current.pendingRequests,
      }),
      async (capturedKernel, capturedInstallation) => {
        const response = await navigator.requestKernel(capturedKernel, {
          RevokeAppFolderGrant: { installation_id: capturedInstallation, grant_id: grantId },
        })
        requireSuccessVariant(response, "AppFolderGrantRevoked", "Could not revoke folder grant.")
      },
    ), [navigator, runOptimisticRemoval])

  return {
    state,
    remembered: view.state === "data",
    busy: approveAction.busy,
    error,
    lastMutationError: () => lastMutationErrorRef.current,
    refresh: refreshAction.run,
    approveFolderGrant: approveAction.run,
    declineFolderRequest,
    revokeFolderGrant,
  }
}

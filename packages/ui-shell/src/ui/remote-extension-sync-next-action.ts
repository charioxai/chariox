// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type RemoteExtensionSyncNextActionStatus = {
  readonly state?: string | null
  readonly manifest_hash?: string | null
  readonly last_error?: string | null
  readonly pending_revoke?: boolean | null
} | null | undefined

type RemoteExtensionSyncStatusLineOptions = {
  readonly unknownLabel?: string
  readonly includeNext?: boolean
  readonly hashPrefix?: "hash=" | ""
  readonly agentRef?: string
  readonly workerMachine?: string | null
}

export function formatRemoteExtensionSyncStatusLine(
  status: RemoteExtensionSyncNextActionStatus,
  options: RemoteExtensionSyncStatusLineOptions = {},
): string {
  const unknownLabel = options.unknownLabel ?? "pending"
  if (!status) {
    const parts = [unknownLabel]
    const next = remoteExtensionSyncStatusNext(status, options)
    if (next) parts.push(`next=${next}`)
    return parts.join(", ")
  }
  const state = normalizedSyncState(status.state)
  const manifestHash = status.manifest_hash?.trim() ?? ""
  const lastError = status.last_error?.trim() ?? ""
  const hash = manifestHash ? `${options.hashPrefix ?? "hash="}${manifestHash.slice(0, 12)}` : null
  const details = [
    state ?? unknownLabel,
    status.pending_revoke ? "pending revoke" : null,
    hash,
    lastError ? `error=${lastError}` : null,
  ].filter(Boolean)
  const next = remoteExtensionSyncStatusNext(status, options)
  if (next) details.push(`next=${next}`)
  return details.join(", ")
}

export function formatRemoteExtensionSyncNextAction(
  status: RemoteExtensionSyncNextActionStatus,
  agentRef: string,
  workerMachine?: string | null,
): string | null {
  const agent = agentRef.trim()
  if (!agent) return null
  const worker = workerMachine?.trim() ?? ""
  const state = normalizedSyncState(status?.state)
  if (status?.pending_revoke) {
    return worker
      ? `keep the home revoke in place; run /extension sync-status ${agent}; run /machine kernels ${worker} if the revoke stays pending; use /extension sync-retry ${agent} after the worker reconnects`
      : `keep the home revoke in place; run /extension sync-status ${agent}; run /kernel remote-runtime to identify worker connectivity if the revoke stays pending; use /extension sync-retry ${agent} after the worker reconnects`
  }
  if (!status || state === "pending" || state === "syncing") {
    return worker
      ? `home keeps stale home-proxy calls blocked until the worker manifest settles; run /extension sync-status ${agent}; run /machine kernels ${worker} if it does not settle; use /extension sync-retry ${agent} after worker connectivity is healthy`
      : `home keeps stale home-proxy calls blocked until the worker manifest settles; run /extension sync-status ${agent}; run /kernel remote-runtime if it does not settle; use /extension sync-retry ${agent} after worker connectivity is healthy`
  }
  if (state === "failed" || state === "stale" || state === "missing") {
    return worker
      ? `home keeps stale home-proxy calls blocked; run /extension sync-status ${agent}; run /machine kernels ${worker}; use /extension sync-retry ${agent} after worker connectivity is healthy`
      : `home keeps stale home-proxy calls blocked; run /extension sync-status ${agent}; run /kernel remote-runtime to identify worker connectivity; use /extension sync-retry ${agent} after worker connectivity is healthy`
  }
  return null
}

function normalizedSyncState(value: string | null | undefined): string | null {
  const normalized = value?.trim().toLowerCase() ?? ""
  return normalized || null
}

function remoteExtensionSyncStatusNext(
  status: RemoteExtensionSyncNextActionStatus,
  options: RemoteExtensionSyncStatusLineOptions,
): string | null {
  const agentRef = options.agentRef?.trim() ?? ""
  if (options.includeNext === false || !agentRef) {
    return null
  }
  const state = normalizedSyncState(status?.state)
  const lastError = status?.last_error?.trim() ?? ""
  if (status && state === "synced" && !status.pending_revoke && !lastError) {
    return null
  }
  return formatRemoteExtensionSyncNextAction(status, agentRef, options.workerMachine)
    ?? `run /extension sync-status ${agentRef}`
}

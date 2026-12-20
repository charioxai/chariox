// SPDX-License-Identifier: AGPL-3.0-only
// Data-plane hook for the Store window: reads remembered catalog/details from the shared DataStore
// (`storeCatalogResource` / `storeAppDetailResource`), refreshes live when `desktopAppsResource` changes
// on the selected machine (installs/uninstalls from any client), guards against stale cross-machine or
// cross-App responses, and runs installs through `useAction`.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  desktopAppsResource, storeAppDetailResource, storeCatalogResource, type DesktopApp, type KernelId, type Navigator, type StoreAppDetail, type StoreAppSummary, type StoreCatalogListing,
} from "@chariox/terminal-domain"
import { getStoreApp, installStoreApp, listStoreApps } from "@chariox/terminal-domain/app-store"
import {
  appInstallFailureReason,
  getAppInstallOperationRequest,
  readAppInstallOperation,
} from "@chariox/terminal-domain/passkeys/app-install-follow"
import { reportBackgroundReadError } from "../ui-error.js"
import { useOptionalDataStore } from "./data-context.js"
import { useAction } from "./use-action.js"
import { useOptionalResource } from "./use-resource.js"

export interface StoreInstallTracker {
  readonly appId: string
  readonly kernelId: KernelId
  readonly requestId: string
  readonly label: string
  /** Real download/install progress in [0, 1], or null while indeterminate before the first real progress update arrives. */
  readonly progress: number | null
}

export interface StoreActionError {
  readonly appId: string
  readonly message: string
}

/** Map raw kernel/transport Store errors into a single plain actionable line with no URLs or codes. */
export function plainStoreErrorMessage(err: unknown, mode: "read" | "install"): string {
  const raw = (err instanceof Error ? err.message : String(err ?? "")).trim()
  const lower = raw.toLowerCase()
  if (lower.includes("publisher_revoked") || lower.includes("publisher was revoked")) {
    return "This publisher was revoked on this machine. Re-enable it in Settings before installing."
  }
  if (lower.includes("store_install_conflict") || lower.includes("already belongs to a different")) {
    return "An install is already in progress. Wait a moment and try again."
  }
  if (lower.includes("store_publisher_untrusted") || lower.includes("not a trusted publisher pin")) {
    return "This machine doesn't have a trusted publisher pin for this Store. Restore its built-in publisher pin, then try again."
  }
  if (
    lower.includes("store_digest_mismatch")
    || lower.includes("store_catalog_invalid")
    || lower.includes("store_catalog_expired")
    || lower.includes("store_catalog_untrusted")
    || lower.includes("store_signature_invalid")
  ) {
    return "The Store couldn't be verified right now. Try again later."
  }
  if (lower.includes("storage_unavailable")) {
    return "This machine couldn't save the App. Try again in a moment."
  }
  if (lower.includes("store_download_timeout") || lower.includes("download stalled")) {
    return "The App download stalled. Check your connection and try again."
  }
  if (
    lower.includes("store_unavailable")
    || lower.includes("connection refused")
    || lower.includes("connect error")
    || lower.includes("failed to download")
    || lower.includes("unreachable")
    || lower.includes("timed out")
    || lower.includes("timeout")
    || lower.includes("http://")
    || lower.includes("https://")
    || lower.includes("os error")
    || lower.includes("code=")
    || lower.includes("local transport")
    || lower.includes("retryable=")
  ) {
    return "The Store isn't reachable right now. Try again in a moment."
  }
  return mode === "install"
    ? "Couldn't start the install right now. Try again in a moment."
    : "The Store isn't reachable right now. Try again in a moment."
}

const clampProgress = (value: number): number => Math.max(0, Math.min(1, value))
const finiteNumber = (value: unknown): number | null => (typeof value === "number" && Number.isFinite(value) ? value : null)

/** Derive real download/install progress in [0, 1] from kernel bytes or lifecycle phase; null when indeterminate. */
export function readStoreInstallProgress(operation: unknown): number | null {
  if (!operation || typeof operation !== "object") return null
  const op = operation as Record<string, unknown>
  const received = finiteNumber(op.downloaded_bytes ?? op.received_bytes ?? op.downloadedBytes ?? op.receivedBytes)
  const total = finiteNumber(op.total_bytes ?? op.package_bytes ?? op.totalBytes ?? op.packageBytes)
  if (received !== null && total !== null && received >= 0 && total > 0) {
    return clampProgress(received / total)
  }
  const explicit = finiteNumber(op.progress)
  if (explicit !== null) return clampProgress(explicit)
  switch (op.phase) {
    case "preparing": return 0.25
    case "awaiting_approval": return 0.45
    case "queued": return 0.65
    case "starting": return 0.85
    case "committed": return 1
    default: return null
  }
}

function phaseLabel(phase: string): string {
  switch (phase) {
    case "preparing": return "Preparing package…"
    case "awaiting_approval": return "Waiting for your approval…"
    case "queued": return "Queued to start…"
    case "starting": return "Starting App…"
    case "committed": return "Installed"
    case "cancelled": return "Cancelled"
    case "failed": return "Install failed"
    default: return "Installing…"
  }
}

const detailKey = (kernelId: KernelId, appId: string): string => `${kernelId}\u0000${appId}`

function releaseAppsSignature(apps: readonly DesktopApp[] | undefined): string {
  if (!apps || apps.length === 0) return ""
  return apps
    .filter(app => app.channel !== "dev")
    .map(app => `${app.appId}:${app.installationId}:${app.generation ?? ""}`)
    .sort()
    .join("|")
}

export function useAppStore(
  navigator: Navigator,
  kernelId: KernelId | null,
  selectedAppId: string | null,
) {
  const dataStore = useOptionalDataStore()
  const catalogView = useOptionalResource(storeCatalogResource, kernelId, undefined)
  const detailParams = useMemo(() => ({ appId: selectedAppId ?? "" }), [selectedAppId])
  const detailView = useOptionalResource(
    storeAppDetailResource,
    kernelId && selectedAppId ? kernelId : null,
    detailParams,
  )
  const desktopAppsView = useOptionalResource(desktopAppsResource, kernelId, undefined)
  const desktopAppsSig = useMemo(
    () => (desktopAppsView.state === "data" ? releaseAppsSignature(desktopAppsView.data) : null),
    [desktopAppsView],
  )

  // Local keyed fallback when mounted outside a DataProvider (e.g. isolated unit tests).
  const [fallbackCatalogs, setFallbackCatalogs] = useState<ReadonlyMap<KernelId, StoreCatalogListing>>(() => new Map())
  const [fallbackDetails, setFallbackDetails] = useState<ReadonlyMap<string, StoreAppDetail>>(() => new Map())
  const fallbackCatalogsRef = useRef(fallbackCatalogs)
  const fallbackDetailsRef = useRef(fallbackDetails)
  fallbackCatalogsRef.current = fallbackCatalogs
  fallbackDetailsRef.current = fallbackDetails
  const [loadingCatalogFor, setLoadingCatalogFor] = useState<KernelId | null>(null)
  const [loadingDetailKey, setLoadingDetailKey] = useState<string | null>(null)
  const [readErrorByScope, setReadErrorByScope] = useState<{ readonly scope: string; readonly message: string } | null>(null)
  const [actionErrorByScope, setActionErrorByScope] = useState<{ readonly scope: string; readonly appId: string; readonly message: string } | null>(null)
  const [installing, setInstalling] = useState<StoreInstallTracker | null>(null)

  const activeKernelRef = useRef<KernelId | null>(kernelId)
  const activeAppRef = useRef<string | null>(selectedAppId)
  activeKernelRef.current = kernelId
  activeAppRef.current = selectedAppId

  const catalogSeqByKernel = useRef<Map<KernelId, number>>(new Map())
  const detailSeqByKey = useRef<Map<string, number>>(new Map())
  const pollTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const lastDesktopSigByKernel = useRef<Map<KernelId, string>>(new Map())

  const clearPoll = useCallback(() => {
    if (pollTimer.current) {
      clearTimeout(pollTimer.current)
      pollTimer.current = null
    }
  }, [])

  const currentScope = `${kernelId ?? ""}\u0000${selectedAppId ?? ""}`

  const loadCatalog = useCallback(async (targetKernelId: KernelId) => {
    const seq = (catalogSeqByKernel.current.get(targetKernelId) ?? 0) + 1
    catalogSeqByKernel.current.set(targetKernelId, seq)
    if (activeKernelRef.current === targetKernelId) {
      setLoadingCatalogFor(targetKernelId)
      setReadErrorByScope(prev => (prev?.scope.startsWith(`${targetKernelId}\u0000`) ? null : prev))
    }
    try {
      const listing = await listStoreApps(req => navigator.requestKernel(targetKernelId, req))
      // Fence cache writes per kernel key so an older slow read can never overwrite a fresher read.
      if (catalogSeqByKernel.current.get(targetKernelId) !== seq) return
      if (dataStore) {
        dataStore.put(storeCatalogResource, targetKernelId, undefined, listing)
      } else {
        setFallbackCatalogs(prev => new Map(prev).set(targetKernelId, listing))
      }
      if (activeKernelRef.current === targetKernelId) {
        setReadErrorByScope(prev => (prev?.scope.startsWith(`${targetKernelId}\u0000`) ? null : prev))
      }
    } catch (err) {
      if (catalogSeqByKernel.current.get(targetKernelId) === seq) {
        const hasRemembered = dataStore
          ? dataStore.view(storeCatalogResource, targetKernelId, undefined).state === "data"
          : fallbackCatalogsRef.current.has(targetKernelId)
        if (hasRemembered) {
          reportBackgroundReadError("store.catalog", err)
        } else if (activeKernelRef.current === targetKernelId) {
          setReadErrorByScope({
            scope: `${targetKernelId}\u0000${activeAppRef.current ?? ""}`,
            message: plainStoreErrorMessage(err, "read"),
          })
        }
      }
    } finally {
      if (catalogSeqByKernel.current.get(targetKernelId) === seq) {
        setLoadingCatalogFor(prev => (prev === targetKernelId ? null : prev))
      }
    }
  }, [navigator, dataStore])

  const loadDetail = useCallback(async (targetKernelId: KernelId, appId: string) => {
    const key = detailKey(targetKernelId, appId)
    const seq = (detailSeqByKey.current.get(key) ?? 0) + 1
    detailSeqByKey.current.set(key, seq)
    if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
      setLoadingDetailKey(key)
      setReadErrorByScope(prev => (prev?.scope === key ? null : prev))
    }
    try {
      const res = await getStoreApp(req => navigator.requestKernel(targetKernelId, req), appId)
      // Fence cache writes per (kernel, appId) key so reversed responses cannot resurrect stale status.
      if (detailSeqByKey.current.get(key) !== seq) return
      if (dataStore) {
        dataStore.put(storeAppDetailResource, targetKernelId, { appId }, res.app)
      } else {
        setFallbackDetails(prev => new Map(prev).set(key, res.app))
      }
      if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
        setReadErrorByScope(prev => (prev?.scope === key ? null : prev))
      }
    } catch (err) {
      if (detailSeqByKey.current.get(key) === seq) {
        const hasRemembered = dataStore
          ? dataStore.view(storeAppDetailResource, targetKernelId, { appId }).state === "data"
          : fallbackDetailsRef.current.has(key)
        if (hasRemembered) {
          reportBackgroundReadError("store.detail", err)
        } else if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
          setReadErrorByScope({
            scope: key,
            message: plainStoreErrorMessage(err, "read"),
          })
        }
      }
    } finally {
      if (detailSeqByKey.current.get(key) === seq) {
        setLoadingDetailKey(prev => (prev === key ? null : prev))
      }
    }
  }, [navigator, dataStore])

  // Load catalog on machine selection / mount
  useEffect(() => {
    if (!kernelId) {
      setLoadingCatalogFor(null)
      return
    }
    void loadCatalog(kernelId)
  }, [kernelId, loadCatalog])

  // Load detail on (machine, appId) selection
  useEffect(() => {
    if (!kernelId || !selectedAppId) {
      setLoadingDetailKey(null)
      return
    }
    void loadDetail(kernelId, selectedAppId)
  }, [kernelId, selectedAppId, loadDetail])

  // Refresh Store state automatically when another client installs or uninstalls an App on this kernel.
  useEffect(() => {
    if (!kernelId || desktopAppsSig === null) return
    const previous = lastDesktopSigByKernel.current.get(kernelId)
    lastDesktopSigByKernel.current.set(kernelId, desktopAppsSig)
    if (previous !== undefined && previous !== desktopAppsSig) {
      void loadCatalog(kernelId)
      if (selectedAppId) void loadDetail(kernelId, selectedAppId)
    }
  }, [kernelId, desktopAppsSig, selectedAppId, loadCatalog, loadDetail])

  useEffect(() => () => clearPoll(), [clearPoll])

  const installAction = useAction("store.install", async (app: StoreAppSummary | StoreAppDetail) => {
    const targetKernelId = activeKernelRef.current
    if (!targetKernelId || installing) return
    clearPoll()
    const requestId = `store-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`
    setInstalling({ appId: app.appId, kernelId: targetKernelId, requestId, label: "Installing", progress: null })
    setActionErrorByScope(null)
    try {
      const op = await installStoreApp(req => navigator.requestKernel(targetKernelId, req), {
        appId: app.appId,
        version: app.version,
        requestId,
      })
      setInstalling({
        appId: app.appId,
        kernelId: targetKernelId,
        requestId: op.requestId,
        label: phaseLabel(op.phase),
        progress: readStoreInstallProgress(op),
      })

      let attempts = 0
      const poll = async () => {
        attempts += 1
        try {
          const statusRes = await navigator.requestKernel(targetKernelId, getAppInstallOperationRequest(op.requestId))
          const rawOp = (statusRes as { AppInstallOperationStatus?: { operation?: Record<string, unknown> } })?.AppInstallOperationStatus?.operation
          const progress = readAppInstallOperation(statusRes, op.requestId)
          if (progress.state === "done") {
            clearPoll()
            setInstalling(null)
            await loadCatalog(targetKernelId)
            await loadDetail(targetKernelId, app.appId)
            return
          }
          if (progress.state === "failed") {
            clearPoll()
            setInstalling(null)
            if (activeKernelRef.current === targetKernelId) {
              setActionErrorByScope({
                scope: `${targetKernelId}\u0000${activeAppRef.current ?? ""}`,
                appId: app.appId,
                message: appInstallFailureReason(progress.code),
              })
            }
            return
          }
          const nextRatio = readStoreInstallProgress(rawOp)
          const nextPhase = typeof rawOp?.phase === "string" ? phaseLabel(rawOp.phase) : null
          if (nextRatio !== null || nextPhase !== null) {
            setInstalling(prev => {
              if (!prev || prev.requestId !== op.requestId) return prev
              const mergedProgress = nextRatio === null
                ? prev.progress
                : prev.progress === null
                  ? nextRatio
                  : Math.max(prev.progress, nextRatio)
              const mergedLabel = nextPhase ?? prev.label
              return mergedProgress === prev.progress && mergedLabel === prev.label
                ? prev
                : { ...prev, label: mergedLabel, progress: mergedProgress }
            })
          }
        } catch {
          // Keep waiting while kernel prepares or awaits owner approval.
        }
        if (attempts < 600) {
          pollTimer.current = setTimeout(() => void poll(), 1000)
        } else {
          setInstalling(null)
        }
      }
      pollTimer.current = setTimeout(() => void poll(), 600)
    } catch (err) {
      setInstalling(null)
      if (activeKernelRef.current === targetKernelId) {
        setActionErrorByScope({
          scope: `${targetKernelId}\u0000${activeAppRef.current ?? ""}`,
          appId: app.appId,
          message: plainStoreErrorMessage(err, "install"),
        })
      }
    }
  })

  const startInstall = useCallback(
    async (app: StoreAppSummary | StoreAppDetail) => {
      await installAction.run(app)
    },
    [installAction],
  )

  const retry = useCallback(() => {
    if (!kernelId) return
    setActionErrorByScope(null)
    void loadCatalog(kernelId)
    if (selectedAppId) void loadDetail(kernelId, selectedAppId)
  }, [kernelId, selectedAppId, loadCatalog, loadDetail])

  // Strictly scoped to the currently selected (kernelId, selectedAppId): never leak another machine's or App's data.
  const activeCatalog: StoreCatalogListing | null = kernelId
    ? (dataStore
      ? (catalogView.state === "data" ? catalogView.data : null)
      : (fallbackCatalogs.get(kernelId) ?? null))
    : null
  const apps: readonly StoreAppSummary[] = activeCatalog?.apps ?? []
  const notConfigured: string | null = activeCatalog?.notConfiguredMessage ?? null

  const rawDetail: StoreAppDetail | null = kernelId && selectedAppId
    ? (dataStore
      ? (detailView.state === "data" ? detailView.data : null)
      : (fallbackDetails.get(detailKey(kernelId, selectedAppId)) ?? null))
    : null
  const detail: StoreAppDetail | null = rawDetail && rawDetail.appId === selectedAppId ? rawDetail : null

  const loading = kernelId !== null && loadingCatalogFor === kernelId
  const detailLoading = kernelId !== null && selectedAppId !== null && loadingDetailKey === detailKey(kernelId, selectedAppId)
  const error = readErrorByScope && readErrorByScope.scope === currentScope ? readErrorByScope.message : null
  const actionError: StoreActionError | null = actionErrorByScope && actionErrorByScope.scope === currentScope
    ? { appId: actionErrorByScope.appId, message: actionErrorByScope.message }
    : null

  return { apps, notConfigured, loading, error, actionError, detail, detailLoading, installing, startInstall, retry }
}

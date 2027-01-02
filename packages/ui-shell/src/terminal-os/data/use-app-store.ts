// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-plane hook for the Store window: reads remembered catalog/details from the shared DataStore
// (`storeCatalogResource` / `storeAppDetailResource`), refreshes live when `desktopAppsResource` changes
// on the selected machine (installs/uninstalls from any client), guards against stale cross-machine or
// cross-App responses, runs installs through `useAction`, and follows the machine's running installs as the kernel
// measures them (`readStoreInstalls`), whichever page started them: a reload finds its install again.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { desktopAppsResource, deviceLockRefusal, deviceLockResource, storeAppDetailResource, storeCatalogResource, type DesktopApp, type KernelId, type Navigator, type StoreAppDetail, type StoreAppSummary, type StoreCatalogListing } from "@chariox/terminal-domain"
import { uninstallInstalledApp } from "@chariox/terminal-domain/app-actions"
import { appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import {
  getStoreApp, installStoreApp, listStoreApps, readStoreInstalls, storeInstallFraction, waitsForOwner, type StoreInstallProgress, type StoreInstallStep,
} from "@chariox/terminal-domain/app-store"
import { appInstallFailureReason } from "@chariox/terminal-domain/passkeys/app-install-follow"
import { reportBackgroundReadError } from "../ui-error.js"
import type { UninstallAppTarget, WatchReinstall } from "../uninstall-app-confirm.js"
import { usePasskeyHub } from "../passkey-context.js"
import { documentVisibility } from "../visible-poll.js"
import { useOptionalDataStore } from "./data-context.js"
import { useAction } from "./use-action.js"
import { refusedByLock } from "./use-reads-after-unlock.js"
import { useOptionalResource } from "./use-resource.js"

export interface StoreInstallTracker {
  readonly appId: string
  readonly kernelId: KernelId
  readonly requestId: string
  readonly label: string
  /** How full the ring is, 0 to 1, from what the kernel measured; null while nothing is measured. */
  readonly fraction: number | null
}

export interface StoreActionError {
  readonly appId: string
  readonly message: string
}

/** Map raw kernel/transport Store errors into a single plain actionable line with no URLs or codes. */
export function plainStoreErrorMessage(err: unknown, mode: "read" | "install"): string {
  const raw = (err instanceof Error ? err.message : String(err ?? "")).trim()
  const lower = raw.toLowerCase()
  const lockRefusal = deviceLockRefusal(err)
  if (lockRefusal.code === "device_locked" || lower === "device_locked" || lower.includes("device_locked")) {
    const message = lockRefusal.code === "device_locked" && lockRefusal.message && !/^device_locked$/i.test(lockRefusal.message)
      ? lockRefusal.message
      : null
    return message ?? (mode === "install"
      ? "This device is locked. Unlock it to install Apps from the Store."
      : "This device is locked. Unlock it to use the Store.")
  }
  if (lower.includes("publisher_revoked") || lower.includes("publisher was revoked")) {
    return "This publisher was revoked on this machine. Re-enable it in Settings before installing."
  }
  if (lower.includes("store_install_conflict") || lower.includes("already belongs to a different")) {
    return "An install is already in progress. Wait a moment and try again."
  }
  if (lower.includes("store_publisher_untrusted") || lower.includes("not a trusted publisher pin")) {
    return "This machine doesn't have a trusted publisher pin for this Store. Restore its built-in publisher pin, then try again."
  }
  if (lower.includes("store_auth_required")) {
    const address = raw.match(/https?:\/\/[^\s"'<>()]+/i)?.[0]
    return address
      ? `The Store address (${address}) asks for a sign-in, so this machine can't read it.`
      : "This Store address asks for a sign-in, so this machine can't read it."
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

const stepLabels: Readonly<Record<StoreInstallStep, string>> = {
  downloading: "Downloading…",
  checking: "Checking package…",
  preparing: "Preparing package…",
  awaiting_approval: "Waiting for your approval…",
  queued: "Queued to start…",
  starting: "Starting App…",
  installed: "Installed",
  cancelled: "Cancelled",
  failed: "Install failed",
}

const hasEnded = (install: StoreInstallProgress): boolean =>
  install.step === "installed" || install.step === "cancelled" || install.step === "failed"

/** A Store failure keeps the Store's wording, a failure of the App install service its own. */
const installFailureMessage = (code: string | null): string =>
  code?.startsWith("store_") || code === "publisher_revoked" || code === "storage_unavailable" || code === "device_locked"
    ? plainStoreErrorMessage(code, "install")
    : appInstallFailureReason(code)

/** How often a running install is read, how often an open Store checks for installs started outside it, and how many reads in a row may fail before the page gives up on the machine. */
const progressReadMs = 400
const waitingReadMs = 1_000
const idleWatchReadMs = 1_500
const failedReadLimit = 30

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
  refreshRevision = 0,
  onAppUninstalled?: (target: UninstallAppTarget, watchReinstall: WatchReinstall) => void,
) {
  const dataStore = useOptionalDataStore()
  const passkeyHub = usePasskeyHub()
  const catalogView = useOptionalResource(storeCatalogResource, kernelId, undefined)
  const detailParams = useMemo(() => ({ appId: selectedAppId ?? "" }), [selectedAppId])
  const detailView = useOptionalResource(
    storeAppDetailResource,
    kernelId && selectedAppId ? kernelId : null,
    detailParams,
  )
  const desktopAppsView = useOptionalResource(desktopAppsResource, kernelId, undefined)
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const kernelLocked = lockView.state === "data" && lockView.data.locked && lockView.data.enforced_for_client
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
  const [settledCatalogFor, setSettledCatalogFor] = useState<KernelId | null>(null)
  const [settledDetailKey, setSettledDetailKey] = useState<string | null>(null)
  const [catalogErrorByKernel, setCatalogErrorByKernel] = useState<{ readonly kernelId: KernelId; readonly message: string; readonly locked?: boolean } | null>(null)
  const [detailErrorByKey, setDetailErrorByKey] = useState<{ readonly key: string; readonly message: string; readonly locked?: boolean } | null>(null)
  const [actionErrorByScope, setActionErrorByKernel] = useState<{ readonly kernelId: KernelId; readonly appId: string; readonly message: string; readonly locked?: boolean } | null>(null)
  const [installs, setInstalls] = useState<readonly StoreInstallTracker[]>([])
  /** The machine's open questions about updates that add rights, by the App they are about. */
  const [questionsByKernel, setQuestionsByKernel] = useState<{ readonly kernelId: KernelId; readonly questions: readonly StoreInstallProgress[] } | null>(null)
  /** Questions answered here with Update, until the kernel has taken the answer. */
  const answered = useRef(new Set<string>())
  const [uninstallingScope, setUninstallingScope] = useState<{ readonly kernelId: KernelId; readonly appId: string } | null>(null)
  const onAppUninstalledRef = useRef(onAppUninstalled)
  onAppUninstalledRef.current = onAppUninstalled

  const activeKernelRef = useRef<KernelId | null>(kernelId)
  const activeAppRef = useRef<string | null>(selectedAppId)
  activeKernelRef.current = kernelId
  activeAppRef.current = selectedAppId

  const catalogSeqByKernel = useRef<Map<KernelId, number>>(new Map())
  const detailSeqByKey = useRef<Map<string, number>>(new Map())
  /** The next read of the running installs; a newer follow of any machine ends the older one. */
  const followTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const followRun = useRef(0)
  /** Installs this page saw running, by request id. Only these may end with a message or a refresh. */
  const followed = useRef<Map<string, StoreInstallTracker>>(new Map())
  /** Ended installs already accounted for on this Store session, keyed by `${kernelId}\0${requestId}`. */
  const seenEnded = useRef<Set<string>>(new Set())
  /** Machines whose initial ended-install baseline has been recorded (so pre-existing failures stay silent). */
  const hasBaseline = useRef<Set<KernelId>>(new Set())
  /** This page's own install requests that the kernel has not answered yet. */
  const asking = useRef<Set<string>>(new Set())
  /** Active claims on PasskeyHub suppressing duplicate failure sheets while Store shows failures inline. */
  const claimedFailures = useRef<Map<string, () => void>>(new Map())
  const lastDesktopSigByKernel = useRef<Map<KernelId, string>>(new Map())
  const lastRefreshRevisionRef = useRef(refreshRevision)
  const refusedByLockRef = useRef<{ kernelId: KernelId | null; catalog: boolean; detailAppId: string | null; installs: boolean }>({
    kernelId,
    catalog: false,
    detailAppId: null,
    installs: false,
  })
  if (refusedByLockRef.current.kernelId !== kernelId) {
    refusedByLockRef.current = { kernelId, catalog: false, detailAppId: null, installs: false }
  }
  const lockStateRef = useRef<{ kernelId: KernelId | null; locked: boolean }>({ kernelId, locked: kernelLocked })
  const unlockEpochRef = useRef(0)


  const loadCatalog = useCallback(async (targetKernelId: KernelId) => {
    const seq = (catalogSeqByKernel.current.get(targetKernelId) ?? 0) + 1
    const startedUnlock = unlockEpochRef.current
    catalogSeqByKernel.current.set(targetKernelId, seq)
    if (activeKernelRef.current === targetKernelId) {
      setLoadingCatalogFor(targetKernelId)
      setCatalogErrorByKernel(prev => (prev?.kernelId === targetKernelId ? null : prev))
    }
    try {
      const listing = await listStoreApps(req => navigator.requestKernel(targetKernelId, req))
      // Fence cache writes per kernel key so an older slow read can never overwrite a fresher read.
      if (catalogSeqByKernel.current.get(targetKernelId) !== seq) return
      if (refusedByLockRef.current.kernelId === targetKernelId) refusedByLockRef.current.catalog = false
      if (dataStore) {
        dataStore.put(storeCatalogResource, targetKernelId, undefined, listing)
      } else {
        setFallbackCatalogs(prev => new Map(prev).set(targetKernelId, listing))
      }
      if (activeKernelRef.current === targetKernelId) {
        setCatalogErrorByKernel(prev => (prev?.kernelId === targetKernelId ? null : prev))
      }
    } catch (err) {
      if (catalogSeqByKernel.current.get(targetKernelId) === seq) {
        const isLockRefusal = refusedByLock(err)
        if (isLockRefusal && activeKernelRef.current === targetKernelId && unlockEpochRef.current !== startedUnlock) {
          void loadCatalog(targetKernelId)
          return
        }
        if (isLockRefusal && refusedByLockRef.current.kernelId === targetKernelId) {
          refusedByLockRef.current.catalog = true
        }
        const hasRemembered = dataStore
          ? dataStore.view(storeCatalogResource, targetKernelId, undefined).state === "data"
          : fallbackCatalogsRef.current.has(targetKernelId)
        if (hasRemembered) {
          if (!isLockRefusal) reportBackgroundReadError("store.catalog", err)
        } else if (activeKernelRef.current === targetKernelId) {
          setCatalogErrorByKernel({
            kernelId: targetKernelId,
            message: plainStoreErrorMessage(err, "read"),
            locked: isLockRefusal,
          })
        }
      }
    } finally {
      if (catalogSeqByKernel.current.get(targetKernelId) === seq) {
        setSettledCatalogFor(targetKernelId)
        setLoadingCatalogFor(prev => (prev === targetKernelId ? null : prev))
      }
    }
  }, [navigator, dataStore])

  const loadDetail = useCallback(async (targetKernelId: KernelId, appId: string) => {
    const key = detailKey(targetKernelId, appId)
    const seq = (detailSeqByKey.current.get(key) ?? 0) + 1
    const startedUnlock = unlockEpochRef.current
    detailSeqByKey.current.set(key, seq)
    if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
      setLoadingDetailKey(key)
      setDetailErrorByKey(prev => (prev?.key === key ? null : prev))
    }
    try {
      const res = await getStoreApp(req => navigator.requestKernel(targetKernelId, req), appId)
      // Fence cache writes per (kernel, appId) key so reversed responses cannot resurrect stale status.
      if (detailSeqByKey.current.get(key) !== seq) return
      if (refusedByLockRef.current.kernelId === targetKernelId && refusedByLockRef.current.detailAppId === appId) {
        refusedByLockRef.current.detailAppId = null
      }
      if (dataStore) {
        dataStore.put(storeAppDetailResource, targetKernelId, { appId }, res.app)
      } else {
        setFallbackDetails(prev => new Map(prev).set(key, res.app))
      }
      if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
        setDetailErrorByKey(prev => (prev?.key === key ? null : prev))
      }
    } catch (err) {
      if (detailSeqByKey.current.get(key) === seq) {
        const isLockRefusal = refusedByLock(err)
        if (isLockRefusal && activeKernelRef.current === targetKernelId && activeAppRef.current === appId && unlockEpochRef.current !== startedUnlock) {
          void loadDetail(targetKernelId, appId)
          return
        }
        if (isLockRefusal && refusedByLockRef.current.kernelId === targetKernelId) {
          refusedByLockRef.current.detailAppId = appId
        }
        const hasRemembered = dataStore
          ? dataStore.view(storeAppDetailResource, targetKernelId, { appId }).state === "data"
          : fallbackDetailsRef.current.has(key)
        if (hasRemembered) {
          if (!isLockRefusal) reportBackgroundReadError("store.detail", err)
        } else if (activeKernelRef.current === targetKernelId && activeAppRef.current === appId) {
          setDetailErrorByKey({
            key,
            message: plainStoreErrorMessage(err, "read"),
            locked: isLockRefusal,
          })
        }
      }
    } finally {
      if (detailSeqByKey.current.get(key) === seq) {
        setSettledDetailKey(key)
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

  // Refresh Store state immediately when an App is uninstalled from the shell's confirmation dialog.
  useEffect(() => {
    if (refreshRevision === lastRefreshRevisionRef.current) return
    lastRefreshRevisionRef.current = refreshRevision
    if (!kernelId) return
    void loadCatalog(kernelId)
    if (selectedAppId) void loadDetail(kernelId, selectedAppId)
  }, [refreshRevision, kernelId, selectedAppId, loadCatalog, loadDetail])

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

  const claimInstallFailure = useCallback((targetKernelId: KernelId, requestId: string) => {
    if (!passkeyHub?.claimInstallFailure || claimedFailures.current.has(requestId)) return
    claimedFailures.current.set(requestId, passkeyHub.claimInstallFailure(targetKernelId, requestId))
  }, [passkeyHub])

  const releaseInstallFailureClaim = useCallback((requestId: string) => {
    const release = claimedFailures.current.get(requestId)
    if (!release) return
    claimedFailures.current.delete(requestId)
    release()
  }, [])

  const releaseAllInstallFailureClaims = useCallback(() => {
    for (const release of claimedFailures.current.values()) release()
    claimedFailures.current.clear()
  }, [])

  const showInstallError = useCallback((tracker: StoreInstallTracker, message: string, locked = false) => {
    if (activeKernelRef.current !== tracker.kernelId) return
    passkeyHub?.acknowledgeInstallFailure?.(tracker.kernelId, tracker.requestId)
    releaseInstallFailureClaim(tracker.requestId)
    setActionErrorByKernel({ kernelId: tracker.kernelId, appId: tracker.appId, message, locked })
  }, [passkeyHub, releaseInstallFailureClaim])

  const endInstall = useCallback((requestId: string): StoreInstallTracker | null => {
    const tracker = followed.current.get(requestId) ?? null
    followed.current.delete(requestId)
    setInstalls(prev => prev.filter(install => install.requestId !== requestId))
    return tracker
  }, [])

  // Reads what the kernel measured while Store is open. Installs started outside this page (for example by an agent)
  // appear the same way; failures that already ended before Store opened stay silent, while new failures show inline.
  const followInstalls = useCallback((targetKernelId: KernelId) => {
    if (followTimer.current) clearTimeout(followTimer.current)
    const run = ++followRun.current
    const visibility = documentVisibility()
    let failedReads = 0
    const isCurrent = () => followRun.current === run && activeKernelRef.current === targetKernelId
    const scheduleNext = (delayMs: number) => {
      if (!isCurrent()) return
      if (followTimer.current) clearTimeout(followTimer.current)
      followTimer.current = setTimeout(() => void read(), delayMs)
    }
    const read = async (): Promise<void> => {
      const startedUnlock = unlockEpochRef.current
      let listed: readonly StoreInstallProgress[]
      try {
        listed = await readStoreInstalls(req => navigator.requestKernel(targetKernelId, req))
        failedReads = 0
        if (refusedByLockRef.current.kernelId === targetKernelId) refusedByLockRef.current.installs = false
      } catch (err) {
        if (!isCurrent()) return
        if (refusedByLock(err)) {
          if (unlockEpochRef.current !== startedUnlock) {
            void read()
            return
          }
          if (refusedByLockRef.current.kernelId === targetKernelId) refusedByLockRef.current.installs = true
          return
        }
        failedReads += 1
        const waiting = [...followed.current.values()].filter(tracker => tracker.kernelId === targetKernelId)
        if (waiting.length === 0) {
          if (visibility.visible()) scheduleNext(Math.min(idleWatchReadMs * 2 ** Math.min(failedReads, 4), 30_000))
          return
        }
        if (failedReads < failedReadLimit) {
          scheduleNext(waitingReadMs)
          return
        }
        for (const tracker of waiting) {
          endInstall(tracker.requestId)
          showInstallError(tracker, plainStoreErrorMessage(err, "install"))
        }
        return
      }
      if (!isCurrent()) return
      const isBaseline = !hasBaseline.current.has(targetKernelId)
      hasBaseline.current.add(targetKernelId)
      const ended: StoreInstallProgress[] = []
      const externalEnded: StoreInstallProgress[] = []
      const questions: StoreInstallProgress[] = []
      let moving = false
      for (const install of listed) {
        if (hasEnded(install)) {
          const endedKey = `${targetKernelId}\u0000${install.requestId}`
          if (followed.current.has(install.requestId)) {
            seenEnded.current.add(endedKey)
            ended.push(install)
          } else if (isBaseline) {
            seenEnded.current.add(endedKey)
          } else if (!seenEnded.current.has(endedKey)) {
            seenEnded.current.add(endedKey)
            externalEnded.push(install)
          }
          continue
        }
        // The kernel waits for the owner's answer about this one. It is no running install: the Store
        // stays usable, and Update on its page is the yes.
        if (waitsForOwner(install) && !answered.current.has(install.requestId)) {
          questions.push(install)
          followed.current.delete(install.requestId)
          continue
        }
        moving ||= install.step !== "awaiting_approval" && install.step !== "queued"
        followed.current.set(install.requestId, {
          appId: install.appId, kernelId: targetKernelId, requestId: install.requestId,
          label: stepLabels[install.step], fraction: storeInstallFraction(install),
        })
        claimInstallFailure(targetKernelId, install.requestId)
      }
      // The kernel no longer knows it (it restarted): the Store's own state says what happened.
      const lost = [...followed.current.values()].filter(tracker =>
        tracker.kernelId === targetKernelId && !asking.current.has(tracker.requestId)
        && !listed.some(install => install.requestId === tracker.requestId))
      setInstalls([...followed.current.values()].filter(tracker => tracker.kernelId === targetKernelId))
      setQuestionsByKernel({ kernelId: targetKernelId, questions })
      const allEnded = [...ended, ...externalEnded]
      if (allEnded.some(install => install.step === "installed") || lost.length > 0) {
        // The card shows Open before its ring goes, never Get in between.
        await loadCatalog(targetKernelId)
        if (activeAppRef.current) await loadDetail(targetKernelId, activeAppRef.current)
      }
      for (const install of ended) {
        const tracker = endInstall(install.requestId)
        if (tracker && install.step === "failed") showInstallError(tracker, installFailureMessage(install.failure))
        else releaseInstallFailureClaim(install.requestId)
        if (tracker && install.step === "installed") {
          setActionErrorByKernel(prev => (prev && prev.kernelId === targetKernelId && prev.appId === tracker.appId ? null : prev))
        }
      }
      for (const install of externalEnded) {
        if (install.step === "failed") {
          showInstallError(
            { appId: install.appId, kernelId: targetKernelId, requestId: install.requestId, label: stepLabels.failed, fraction: null },
            installFailureMessage(install.failure),
          )
        } else if (install.step === "installed") {
          setActionErrorByKernel(prev => (prev && prev.kernelId === targetKernelId && prev.appId === install.appId ? null : prev))
        }
      }
      for (const tracker of lost) {
        endInstall(tracker.requestId)
        releaseInstallFailureClaim(tracker.requestId)
      }
      if (!isCurrent()) return
      const waiting = [...followed.current.values()].some(tracker => tracker.kernelId === targetKernelId)
      if (waiting) scheduleNext(moving || asking.current.size > 0 ? progressReadMs : waitingReadMs)
      else if (visibility.visible()) scheduleNext(idleWatchReadMs)
    }
    const offVisibility = visibility.onChange(() => {
      if (!isCurrent()) return
      if (!visibility.visible()) {
        const waiting = [...followed.current.values()].some(tracker => tracker.kernelId === targetKernelId)
        if (!waiting && followTimer.current) {
          clearTimeout(followTimer.current)
          followTimer.current = null
        }
        return
      }
      failedReads = 0
      scheduleNext(0)
    })
    void read()
    return () => {
      offVisibility()
      if (followRun.current === run && followTimer.current) {
        clearTimeout(followTimer.current)
        followTimer.current = null
      }
    }
  }, [navigator, loadCatalog, loadDetail, endInstall, showInstallError, claimInstallFailure, releaseInstallFailureClaim])

  const stopFollow = useRef<(() => void) | null>(null)

  // An install that already runs on this machine (this page was reloaded, or another one started it) shows its ring.
  useEffect(() => {
    setInstalls([])
    stopFollow.current?.()
    stopFollow.current = null
    if (kernelId) {
      hasBaseline.current.delete(kernelId)
      stopFollow.current = followInstalls(kernelId)
    }
    return () => {
      followRun.current += 1
      stopFollow.current?.()
      stopFollow.current = null
      if (followTimer.current) clearTimeout(followTimer.current)
      releaseAllInstallFailureClaims()
    }
  }, [kernelId, followInstalls, releaseAllInstallFailureClaims])

  // Re-read Store catalog, detail, and running installs right after the locked device unlocks.
  useEffect(() => {
    const prev = lockStateRef.current
    const unlocked = prev.kernelId === kernelId && prev.locked && !kernelLocked
    lockStateRef.current = { kernelId, locked: kernelLocked }
    if (!unlocked || !kernelId) return
    unlockEpochRef.current += 1
    setCatalogErrorByKernel(current => (current?.locked && current.kernelId === kernelId ? null : current))
    setDetailErrorByKey(current => (current?.locked && current.key.startsWith(`${kernelId}\u0000`) ? null : current))
    setActionErrorByKernel(current => (current?.locked && current.kernelId === kernelId ? null : current))
    const pending = refusedByLockRef.current
    if (pending.kernelId !== kernelId) return
    if (pending.catalog) {
      pending.catalog = false
      void loadCatalog(kernelId)
    }
    if (selectedAppId && pending.detailAppId === selectedAppId) {
      pending.detailAppId = null
      void loadDetail(kernelId, selectedAppId)
    }
    const hasTrackedInstalls = [...followed.current.values()].some(tracker => tracker.kernelId === kernelId)
    if (pending.installs || hasTrackedInstalls) {
      pending.installs = false
      stopFollow.current?.()
      stopFollow.current = followInstalls(kernelId)
    }
  }, [kernelId, kernelLocked, selectedAppId, loadCatalog, loadDetail, followInstalls])

  const installing = installs.length > 0

  const installAction = useAction("store.install", async (app: StoreAppSummary | StoreAppDetail) => {
    const targetKernelId = activeKernelRef.current
    if (!targetKernelId || installing) return
    const requestId = `store-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`
    const tracker: StoreInstallTracker = { appId: app.appId, kernelId: targetKernelId, requestId, label: "Installing…", fraction: null }
    followed.current.set(requestId, tracker)
    asking.current.add(requestId)
    claimInstallFailure(targetKernelId, requestId)
    setInstalls([tracker])
    setActionErrorByKernel(null)
    const asked = installStoreApp(req => navigator.requestKernel(targetKernelId, req), {
      appId: app.appId,
      version: app.version,
      requestId,
    })
    stopFollow.current?.()
    stopFollow.current = followInstalls(targetKernelId)
    try {
      const started = await asked
      asking.current.delete(requestId)
      // Update answered the open question: the kernel goes on with that same update.
      if (started.requestId !== requestId && followed.current.delete(requestId)) {
        const goesOn = { ...tracker, requestId: started.requestId }
        answered.current.add(goesOn.requestId)
        followed.current.set(goesOn.requestId, goesOn)
        releaseInstallFailureClaim(requestId)
        claimInstallFailure(targetKernelId, goesOn.requestId)
        setInstalls([goesOn])
      }
    } catch (err) {
      asking.current.delete(requestId)
      const isLockRefusal = refusedByLock(err)
      if (!isLockRefusal) {
        // A lost answer is not a failed install: while the kernel still works on it, the ring goes on.
        const running = await readStoreInstalls(req => navigator.requestKernel(targetKernelId, req))
          .then(listed => listed.some(install => install.requestId === requestId && !hasEnded(install)), () => false)
        if (running) return
      }
      if (endInstall(requestId)) showInstallError(tracker, plainStoreErrorMessage(err, "install"), isLockRefusal)
    }
  })

  const startInstall = useCallback(
    async (app: StoreAppSummary | StoreAppDetail) => {
      await installAction.run(app)
    },
    [installAction],
  )

  const uninstallAction = useAction("store.uninstall", async (app: StoreAppDetail, kernelName: string) => {
    const targetKernelId = activeKernelRef.current
    if (!targetKernelId || !app.installationId || installing) return
    setUninstallingScope({ kernelId: targetKernelId, appId: app.appId })
    setActionErrorByKernel(null)
    try {
      const outcome = await uninstallInstalledApp(navigator, {
        kernelId: targetKernelId,
        installationId: app.installationId,
        appId: app.appId,
        ...(app.generation ? { generation: app.generation } : {}),
        deleteData: false,
      })
      if (!outcome.ok) {
        if (activeKernelRef.current === targetKernelId) {
          setActionErrorByKernel({
            kernelId: targetKernelId,
            appId: app.appId,
            message: outcome.message,
          })
        }
        return
      }
      const target: UninstallAppTarget = {
        kernelId: targetKernelId,
        kernelName,
        installationId: app.installationId,
        appId: app.appId,
        name: app.displayName,
        channel: "release",
        ...(app.generation ? { generation: app.generation } : {}),
      }
      onAppUninstalledRef.current?.(target, dismiss => navigator.watchKernelResource(targetKernelId, appInstallationsResource, undefined, {}, listed => {
        const restored = listed.some(entry => {
          if (!entry.hasActiveRelease || entry.appId !== target.appId) return false
          if (entry.installationId !== target.installationId) return false
          return entry.generation !== undefined && BigInt(entry.generation) > BigInt(outcome.removedGeneration)
        })
        if (restored) dismiss()
      }))
      await loadCatalog(targetKernelId)
      if (activeKernelRef.current === targetKernelId && activeAppRef.current === app.appId) {
        await loadDetail(targetKernelId, app.appId)
      }
    } finally {
      setUninstallingScope(prev => (prev && prev.kernelId === targetKernelId && prev.appId === app.appId ? null : prev))
    }
  })

  const startUninstall = useCallback(
    async (app: StoreAppDetail, kernelName: string) => {
      await uninstallAction.run(app, kernelName)
    },
    [uninstallAction],
  )

  const retry = useCallback(() => {
    if (!kernelId) return
    setActionErrorByKernel(null)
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

  const catalogError = kernelId && catalogErrorByKernel?.kernelId === kernelId ? catalogErrorByKernel.message : null
  const currentDetailKey = kernelId && selectedAppId ? detailKey(kernelId, selectedAppId) : null
  const detailError = currentDetailKey && detailErrorByKey?.key === currentDetailKey ? detailErrorByKey.message : null
  const error = selectedAppId ? (detailError ?? catalogError) : catalogError
  const loading = kernelId !== null
    && (loadingCatalogFor === kernelId || (activeCatalog === null && catalogError === null && settledCatalogFor !== kernelId))
  const detailLoading = kernelId !== null && currentDetailKey !== null
    && (loadingDetailKey === currentDetailKey || (detail === null && detailError === null && settledDetailKey !== currentDetailKey))
  const locked = kernelLocked || Boolean(
    (catalogError && catalogErrorByKernel?.locked) || (detailError && detailErrorByKey?.locked)
  )
  const actionError: StoreActionError | null = actionErrorByScope && actionErrorByScope.kernelId === kernelId && (!selectedAppId || selectedAppId === actionErrorByScope.appId)
    ? { appId: actionErrorByScope.appId, message: actionErrorByScope.message }
    : null

  const uninstallingAppId = uninstallingScope && uninstallingScope.kernelId === kernelId ? uninstallingScope.appId : null
  const newRights = selectedAppId && questionsByKernel?.kernelId === kernelId
    ? (questionsByKernel.questions.find(question => question.appId === selectedAppId)?.newRights ?? [])
    : []
  return { newRights, apps, notConfigured, loading, locked, error, actionError, detail, detailLoading, installs, installing, uninstallingAppId, startInstall, startUninstall, retry }
}

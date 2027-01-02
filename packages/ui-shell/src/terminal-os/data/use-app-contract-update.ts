// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Handles an installed App that cannot open because its active release uses an older App contract:
// checks Store availability, attaches to any in-flight Store update, lets the person start the update
// right from the App window, explains clearly when the Store has no fitting version, and reopens once committed.
import { useCallback, useEffect, useRef, useState } from "react"
import { desktopAppsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import {
  installStoreApp,
  readStoreInstalls,
  waitsForOwner,
  type StoreInstallProgress,
  type StoreInstallStep,
} from "@chariox/terminal-domain/app-store"
import { appInstallFailureReason, getAppInstallOperationRequest } from "@chariox/terminal-domain/passkeys/app-install-follow"

import { formatAppUpdateRequiredMessage } from "../../user-app-views/native-app-view.js"
import { plainStoreErrorMessage } from "./use-app-store.js"
import { useOptionalResource } from "./use-resource.js"

export type AppContractUpdateState =
  | { readonly kind: "idle" }
  | { readonly kind: "checking"; readonly message: string }
  | { readonly kind: "developer"; readonly message: string }
  | { readonly kind: "update-available"; readonly message: string; readonly version: string | null; readonly appId: string; readonly newRights?: readonly string[] }
  | { readonly kind: "updating"; readonly message: string; readonly step: StoreInstallStep | "starting" }
  | { readonly kind: "no-fitting-version"; readonly message: string }
  | { readonly kind: "not-configured"; readonly message: string }
  | { readonly kind: "store-error"; readonly message: string }
  | { readonly kind: "failed"; readonly message: string; readonly version: string | null; readonly appId: string }

const stepMessages: Readonly<Record<StoreInstallStep, string>> = {
  downloading: "Downloading update…",
  checking: "Checking update…",
  preparing: "Preparing update…",
  awaiting_approval: "Waiting for your approval to update…",
  queued: "Queued to update…",
  starting: "Starting updated App…",
  installed: "Updated. Opening…",
  cancelled: "Update cancelled.",
  failed: "Update failed.",
}

const incompatibleFailureCodes = new Set([
  "app_install_package_incompatible_contract",
  "app_install_package_incompatible_contract_app_older",
  "app_install_package_incompatible_protocol",
  "app_install_package_incompatible_sdk",
  "app_install_package_unsupported_feature",
])

const isRecord = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === "object" && !Array.isArray(v)
const optStr = (v: unknown): string | null => (typeof v === "string" && v.length > 0 ? v : null)
const hasEnded = (install: StoreInstallProgress): boolean =>
  install.step === "installed" || install.step === "cancelled" || install.step === "failed"

/** The rights this version adds, when the kernel has already asked about them; the button beside them is the same question's yes. */
const newRightsOf = (installs: readonly StoreInstallProgress[], appId: string, version: string | null): readonly string[] =>
  installs.filter(entry => entry.appId === appId && entry.version === version).at(-1)?.newRights ?? []

const progressPollMs = 400
const waitingPollMs = 1_000
const maxConsecutiveReadErrors = 30

function isStoreNotFoundError(err: unknown): boolean {
  if (err && typeof err === "object" && "code" in err && err.code === "store_app_not_found") return true
  const raw = (err instanceof Error ? err.message : String(err ?? "")).toLowerCase()
  return raw.includes("store_app_not_found") || raw.includes("was not found in the store catalog")
}

function isStoreUpdateDeclinedError(err: unknown): boolean {
  if (err && typeof err === "object" && "code" in err && err.code === "store_update_declined") return true
  const raw = (err instanceof Error ? err.message : String(err ?? "")).toLowerCase()
  return raw.includes("store_update_declined")
}

function isIncompatibleFailure(code: string | null): boolean {
  return code !== null && incompatibleFailureCodes.has(code)
}

function installFailureMessage(code: string | null): string {
  return code?.startsWith("store_") || code === "publisher_revoked" || code === "storage_unavailable"
    ? plainStoreErrorMessage(code, "install")
    : appInstallFailureReason(code)
}

function noCompatibleStoreVersionMessage(title: string): string {
  return `${title} needs an update, and the Store has no compatible version for this Chariox release yet. Check again later or ask the publisher for an updated package.`
}

function notConfiguredStoreMessage(title: string): string {
  return `${title} needs an update, and no Store is set up on this machine. Configure a Store in Settings or ask the publisher for a compatible package.`
}

function developerRebuildMessage(title: string): string {
  return `${title} needs a rebuild to open on this version of Chariox. Rebuild and push it from your developer Room.`
}

type OperationLookup =
  | { readonly kind: "pending" }
  | { readonly kind: "committed" }
  | { readonly kind: "cancelled" }
  | { readonly kind: "failed"; readonly failure: string | null }
  | { readonly kind: "not_found" }
  | { readonly kind: "error"; readonly error: unknown }

async function readInstallOperationStatus(
  navigator: Navigator,
  kernelId: KernelId,
  requestId: string,
): Promise<OperationLookup> {
  try {
    const response = await navigator.requestKernel(
      kernelId,
      getAppInstallOperationRequest(requestId),
    )
    if (isRecord(response.AppRequestFailed)) {
      const code = optStr(response.AppRequestFailed.code)
      if (code === "not_found") return { kind: "not_found" }
      return { kind: "error", error: new Error(code ?? "install_status_refused") }
    }
    const status = isRecord(response.AppInstallOperationStatus) ? response.AppInstallOperationStatus : null
    const op = status && isRecord(status.operation) ? status.operation : null
    const phase = optStr(op?.phase)
    if (!phase) return { kind: "error", error: new Error("missing_install_operation_phase") }
    if (phase === "committed") return { kind: "committed" }
    if (phase === "cancelled") return { kind: "cancelled" }
    if (phase === "failed") return { kind: "failed", failure: optStr(op?.failure) }
    return { kind: "pending" }
  } catch (error) {
    return { kind: "error", error }
  }
}

export function useAppContractUpdate({
  active,
  developer,
  navigator,
  kernelId,
  installationId,
  appId,
  title,
  knownInFlight,
  onUpdated,
}: {
  readonly active: boolean
  readonly developer: boolean
  readonly navigator: Navigator | undefined
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appId?: string
  readonly title: string
  readonly knownInFlight?: StoreInstallProgress
  readonly onUpdated?: () => void
}) {
  const [state, setState] = useState<AppContractUpdateState>({ kind: "idle" })
  const runEpochRef = useRef(0)
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const onUpdatedRef = useRef(onUpdated)
  onUpdatedRef.current = onUpdated
  const initialGenerationRef = useRef<string | null | undefined>(undefined)

  // Settings already has the kernel's needsUpdate flag. An open window also checks
  // the Store and watches for the installation being updated on another device.
  const windowOpen = active && onUpdated !== undefined
  const desktopApps = useOptionalResource(desktopAppsResource, windowOpen ? kernelId : null, undefined)
  const currentGeneration = desktopApps.state === "data"
    ? (desktopApps.data.find(entry => entry.installationId === installationId)?.generation ?? null)
    : undefined

  const clearPoll = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearTimeout(pollTimerRef.current)
      pollTimerRef.current = null
    }
  }, [])

  // If another window or device updates this installation while this placeholder is visible, reopen right away.
  useEffect(() => {
    if (!windowOpen) {
      initialGenerationRef.current = undefined
      return
    }
    if (currentGeneration === undefined) return
    if (initialGenerationRef.current === undefined) {
      initialGenerationRef.current = currentGeneration
      return
    }
    if (currentGeneration !== null && currentGeneration !== initialGenerationRef.current) {
      initialGenerationRef.current = currentGeneration
      onUpdatedRef.current?.()
    }
  }, [windowOpen, currentGeneration])

  const followUpdate = useCallback((
    epoch: number,
    resolvedAppId: string,
    requestId: string,
    version: string | null,
    initialStep: StoreInstallStep = "preparing",
    answered = false,
  ) => {
    if (!navigator) return
    clearPoll()
    let consecutiveErrors = 0
    setState({ kind: "updating", message: stepMessages[initialStep], step: initialStep })

    const settleFailure = (failureCode: string | null) => {
      if (runEpochRef.current !== epoch) return
      clearPoll()
      if (isIncompatibleFailure(failureCode)) {
        setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        return
      }
      setState({
        kind: "failed",
        message: installFailureMessage(failureCode),
        version,
        appId: resolvedAppId,
      })
    }

    const settleCancelled = () => {
      if (runEpochRef.current !== epoch) return
      clearPoll()
      if (version) {
        setState({
          kind: "update-available",
          message: `Update cancelled. ${formatAppUpdateRequiredMessage(title)}`,
          version,
          appId: resolvedAppId,
        })
      } else {
        setState({
          kind: "failed",
          message: "Update cancelled. Try again when ready.",
          version: null,
          appId: resolvedAppId,
        })
      }
    }

    const poll = async (): Promise<void> => {
      if (runEpochRef.current !== epoch) return
      let listed: readonly StoreInstallProgress[] | null = null
      let progressError: unknown = null
      try {
        listed = await readStoreInstalls(req => navigator.requestKernel(kernelId, req))
      } catch (err) {
        progressError = err
      }
      if (runEpochRef.current !== epoch) return

      const match = listed?.find(entry => entry.requestId === requestId) ?? null
      if (match) {
        consecutiveErrors = 0
        if (match.step === "installed") {
          clearPoll()
          setState({ kind: "updating", message: stepMessages.installed, step: "installed" })
          onUpdatedRef.current?.()
          return
        }
        if (match.step === "cancelled") {
          settleCancelled()
          return
        }
        if (match.step === "failed") {
          settleFailure(match.failure)
          return
        }
        if (!answered && waitsForOwner(match)) {
          clearPoll()
          setState({ kind: "update-available", message: formatAppUpdateRequiredMessage(title), version: match.version, appId: resolvedAppId, newRights: match.newRights })
          return
        }
        setState({ kind: "updating", message: stepMessages[match.step], step: match.step })
        const delay = match.step === "awaiting_approval" || match.step === "queued" ? waitingPollMs : progressPollMs
        pollTimerRef.current = setTimeout(() => void poll(), delay)
        return
      }

      // Not present in Store progress (e.g. kernel restarted or progress read failed): check GetAppInstallOperation.
      // Never treat a transient read error as success.
      const op = await readInstallOperationStatus(navigator, kernelId, requestId)
      if (runEpochRef.current !== epoch) return
      if (op.kind === "committed") {
        clearPoll()
        setState({ kind: "updating", message: stepMessages.installed, step: "installed" })
        onUpdatedRef.current?.()
        return
      }
      if (op.kind === "cancelled") {
        settleCancelled()
        return
      }
      if (op.kind === "failed") {
        settleFailure(op.failure)
        return
      }
      if (op.kind === "pending") {
        consecutiveErrors = 0
        pollTimerRef.current = setTimeout(() => void poll(), waitingPollMs)
        return
      }
      if (op.kind === "not_found" && progressError === null) {
        // The operation is no longer tracked by either Store progress or install operations.
        clearPoll()
        setState({
          kind: "failed",
          message: "Could not confirm whether the update finished. Select Check again to refresh.",
          version,
          appId: resolvedAppId,
        })
        return
      }
      consecutiveErrors += 1
      if (consecutiveErrors < maxConsecutiveReadErrors) {
        pollTimerRef.current = setTimeout(() => void poll(), waitingPollMs)
        return
      }
      clearPoll()
      setState({
        kind: "failed",
        message: plainStoreErrorMessage(progressError ?? (op.kind === "error" ? op.error : null), "install"),
        version,
        appId: resolvedAppId,
      })
    }

    pollTimerRef.current = setTimeout(() => void poll(), progressPollMs)
  }, [clearPoll, kernelId, navigator, title])

  const checkAvailability = useCallback(async () => {
    if (!navigator) return
    clearPoll()
    const epoch = ++runEpochRef.current
    if (developer) {
      setState({ kind: "developer", message: developerRebuildMessage(title) })
      return
    }
    setState({ kind: "checking", message: formatAppUpdateRequiredMessage(title) })

    let resolvedAppId = appId?.trim() || null
    let isDevChannel = false
    if (!resolvedAppId) {
      try {
        const reply = await navigator.requestKernel(kernelId, {
          GetAppInstallation: { installation_id: installationId },
        })
        const inst = isRecord(reply.AppInstallation) && isRecord(reply.AppInstallation.installation)
          ? reply.AppInstallation.installation
          : null
        resolvedAppId = optStr(inst?.app_id)
        isDevChannel = optStr(inst?.channel) === "dev"
      } catch {
        // Fall through to missing appId handling below.
      }
    }
    if (runEpochRef.current !== epoch) return
    if (isDevChannel) {
      setState({ kind: "developer", message: developerRebuildMessage(title) })
      return
    }
    if (!resolvedAppId) {
      setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
      return
    }

    // Attach to an already-running Store update for this App instead of starting a duplicate.
    let known: readonly StoreInstallProgress[] = []
    try {
      const running = await readStoreInstalls(req => navigator.requestKernel(kernelId, req))
      if (runEpochRef.current !== epoch) return
      known = running
      const question = running.find(entry => entry.appId === resolvedAppId && waitsForOwner(entry))
      if (question) {
        setState({ kind: "update-available", message: formatAppUpdateRequiredMessage(title), version: question.version, appId: resolvedAppId, newRights: question.newRights })
        return
      }
      const activeInstall = running.find(entry => entry.appId === resolvedAppId && !hasEnded(entry))
      if (activeInstall) {
        followUpdate(epoch, resolvedAppId, activeInstall.requestId, null, activeInstall.step)
        return
      }
    } catch {
      // Progress read is best-effort; continue to Store catalog lookup.
    }

    try {
      const response = await navigator.requestKernel(kernelId, {
        Store: { action: "get", app_id: resolvedAppId },
      })
      if (runEpochRef.current !== epoch) return
      const store = isRecord(response.Store) ? response.Store : null
      const result = store && isRecord(store.result) ? store.result : null
      if (result?.kind === "not_configured") {
        setState({ kind: "not-configured", message: notConfiguredStoreMessage(title) })
        return
      }
      const app = result?.kind === "app" && isRecord(result.app) ? result.app : null
      const status = optStr(app?.status)
      const version = optStr(app?.version)
      if (!app || !version || status !== "update_available") {
        setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        return
      }
      setState({
        kind: "update-available",
        message: formatAppUpdateRequiredMessage(title),
        version,
        appId: resolvedAppId,
        newRights: newRightsOf(known, resolvedAppId, version),
      })
    } catch (err) {
      if (runEpochRef.current !== epoch) return
      if (isStoreNotFoundError(err)) {
        setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        return
      }
      setState({
        kind: "store-error",
        message: `${title} needs an update, and ${plainStoreErrorMessage(err, "read").replace(/^The Store/, "the Store")}`,
      })
    }
  }, [appId, clearPoll, developer, followUpdate, installationId, kernelId, navigator, title])

  const startUpdate = useCallback(async () => {
    if (!active || !navigator || developer || state.kind === "updating") return
    const offer = state.kind === "update-available" || state.kind === "failed" ? state : null
    const targetAppId = offer?.appId ?? (windowOpen ? undefined : appId)
    if (!targetAppId) return
    const shownOffer = state.kind === "update-available" && Boolean(state.newRights?.length) ? state : null
    const openQuestion = !windowOpen && !shownOffer && knownInFlight && knownInFlight.appId === targetAppId && waitsForOwner(knownInFlight)
      ? knownInFlight
      : null
    const targetVersion = shownOffer?.version ?? openQuestion?.version ?? offer?.version ?? null
    // When this version's new rights are already listed beside the button, Update answers for
    // that version; otherwise let the kernel check whether the request list changed.
    const rightsShown = Boolean(targetVersion) && (Boolean(shownOffer) || Boolean(openQuestion))
    clearPoll()
    const epoch = ++runEpochRef.current
    setState({ kind: "updating", message: "Starting update…", step: "starting" })

    // Reuse an already-observed in-flight Store update when available; otherwise re-check before starting a new request.
    // An open question about new rights is not in flight: pressing Update answers it.
    if (knownInFlight && knownInFlight.appId === targetAppId && !hasEnded(knownInFlight) && !waitsForOwner(knownInFlight)) {
      followUpdate(epoch, targetAppId, knownInFlight.requestId, targetVersion, knownInFlight.step)
      return
    }
    let knownInstalls: readonly StoreInstallProgress[] = []
    try {
      const running = await readStoreInstalls(req => navigator.requestKernel(kernelId, req))
      knownInstalls = running
      if (runEpochRef.current !== epoch) return
      if (!rightsShown) {
        const question = running.find(entry => entry.appId === targetAppId && waitsForOwner(entry))
        if (question) {
          setState({ kind: "update-available", message: formatAppUpdateRequiredMessage(title), version: question.version, appId: targetAppId, newRights: question.newRights })
          return
        }
        const declinedRights = newRightsOf(running, targetAppId, targetVersion)
        if (declinedRights.length > 0) {
          setState({ kind: "update-available", message: formatAppUpdateRequiredMessage(title), version: targetVersion, appId: targetAppId, newRights: declinedRights })
          return
        }
      }
      const activeInstall = running.find(entry => entry.appId === targetAppId && !hasEnded(entry) && !waitsForOwner(entry))
      if (activeInstall) {
        followUpdate(epoch, targetAppId, activeInstall.requestId, targetVersion, activeInstall.step)
        return
      }
    } catch {
      // Proceed to start the install.
    }

    const suffix = `${Date.now()}-${Math.random().toString(16).slice(2, 10)}`
    const requestId = rightsShown ? `app-update-${suffix}` : `store-contract-update-${suffix}`
    try {
      const started = await installStoreApp(req => navigator.requestKernel(kernelId, req), {
        appId: targetAppId,
        ...(targetVersion ? { version: targetVersion } : {}),
        requestId,
      })
      if (runEpochRef.current !== epoch) return
      if (started.phase === "committed") {
        onUpdatedRef.current?.()
        return
      }
      if (started.phase === "failed") {
        if (isIncompatibleFailure(started.failure)) {
          setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        } else {
          setState({
            kind: "failed",
            message: installFailureMessage(started.failure),
            version: targetVersion,
            appId: targetAppId,
          })
        }
        return
      }
      if (started.phase === "cancelled") {
        setState(targetVersion
          ? { kind: "update-available", message: `Update cancelled. ${formatAppUpdateRequiredMessage(title)}`, version: targetVersion, appId: targetAppId }
          : { kind: "failed", message: "Update cancelled. Try again when ready.", version: null, appId: targetAppId })
        return
      }
      const initialStep: StoreInstallStep = started.phase === "awaiting_approval"
        ? "awaiting_approval"
        : started.phase === "queued"
          ? "queued"
          : started.phase === "starting"
            ? "starting"
            : "preparing"
      followUpdate(epoch, targetAppId, started.requestId || requestId, targetVersion, initialStep, rightsShown)
    } catch (err) {
      if (runEpochRef.current !== epoch) return
      // A lost response is not a failed update if the kernel is already running it.
      let runningAfterError: readonly StoreInstallProgress[] = []
      try {
        runningAfterError = await readStoreInstalls(req => navigator.requestKernel(kernelId, req))
        if (runEpochRef.current !== epoch) return
        const activeInstall = runningAfterError.find(entry => entry.requestId === requestId && !hasEnded(entry))
        if (activeInstall) {
          followUpdate(epoch, targetAppId, activeInstall.requestId, targetVersion, activeInstall.step, rightsShown)
          return
        }
      } catch {
        // Fall through to failure classification.
      }
      if (isStoreNotFoundError(err)) {
        setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        return
      }
      if (!rightsShown && isStoreUpdateDeclinedError(err)) {
        const installs = runningAfterError.length > 0 ? runningAfterError : knownInstalls
        const declined = installs.filter(entry => entry.appId === targetAppId && entry.version && entry.newRights.length > 0).at(-1)
        if (declined?.version) {
          setState({
            kind: "update-available",
            message: formatAppUpdateRequiredMessage(title),
            version: declined.version,
            appId: targetAppId,
            newRights: declined.newRights,
          })
          return
        }
      }
      const raw = (isRecord(err) && optStr(err.code)) || (err instanceof Error ? err.message : String(err ?? ""))
      const contract = raw.match(/\bapp_install_package_incompatible_contract(?:_app_older|_app_newer)?\b/)?.[0]
      if (contract && isIncompatibleFailure(contract)) {
        setState({ kind: "no-fitting-version", message: noCompatibleStoreVersionMessage(title) })
        return
      }
      setState({
        kind: "failed",
        message: contract ? installFailureMessage(contract) : plainStoreErrorMessage(err, "install"),
        version: targetVersion,
        appId: targetAppId,
      })
    }
  }, [active, appId, clearPoll, developer, followUpdate, kernelId, knownInFlight, navigator, state, title, windowOpen])

  useEffect(() => {
    if (!active) {
      runEpochRef.current += 1
      clearPoll()
      setState({ kind: "idle" })
      return
    }
    if (windowOpen) void checkAvailability()
    else setState({ kind: "idle" })
    return () => {
      runEpochRef.current += 1
      clearPoll()
    }
  }, [active, checkAvailability, clearPoll, windowOpen])

  return { state, startUpdate, checkAvailability }
}

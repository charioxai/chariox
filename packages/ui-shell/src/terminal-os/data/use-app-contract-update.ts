// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Triggers or follows a Store update for an installed App whose contract is older than the kernel,
// shared by the App's window and its row in Settings > Apps.
import { useCallback, useEffect, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { installStoreApp, readStoreInstalls, type StoreInstallProgress } from "@chariox/terminal-domain/app-store"
import { appInstallFailureReason } from "@chariox/terminal-domain/passkeys/app-install-follow"
import { plainStoreErrorMessage } from "./use-app-store.js"

const POLL_MS = 400
const MAX_FAILED_POLLS = 15
const RETRYABLE_OP_CODES = new Set(["busy", "storage_unavailable"])
const UNCONFIRMED_UPDATE_ERROR = "Could not confirm the update status. Try again."

function updateErrorText(err: unknown): string {
  const raw = (err instanceof Error ? err.message : String(err ?? "")).trim()
  const lower = raw.toLowerCase()
  if (lower.includes("store_app_not_found") || lower.includes("was not found in the store")) {
    return "No newer version is available in the Store yet."
  }
  if (lower.includes("no store is set up") || lower.includes("not configured")) {
    return "No Store is set up on this machine."
  }
  return plainStoreErrorMessage(err, "install")
}

function progressFailureText(code: string | null): string {
  if (code?.startsWith("store_") || code === "publisher_revoked" || code === "storage_unavailable") {
    return plainStoreErrorMessage(code, "install")
  }
  return appInstallFailureReason(code)
}

function hasEnded(progress: StoreInstallProgress): boolean {
  return progress.step === "installed" || progress.step === "cancelled" || progress.step === "failed"
}

export function useAppContractUpdate({
  navigator,
  kernelId,
  appId,
  onUpdated,
}: {
  readonly navigator: Navigator | undefined
  readonly kernelId: KernelId
  readonly appId: string | undefined
  readonly onUpdated?: () => void
}): {
  readonly updating: boolean
  readonly error: string | null
  readonly startUpdate: () => void
} {
  const [updating, setUpdating] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const mountedRef = useRef(true)
  const inFlightRef = useRef(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const onUpdatedRef = useRef(onUpdated)
  onUpdatedRef.current = onUpdated

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      inFlightRef.current = false
      if (timerRef.current !== null) clearTimeout(timerRef.current)
    }
  }, [])

  const startUpdate = useCallback(() => {
    if (!navigator || !appId || inFlightRef.current) return
    inFlightRef.current = true
    setUpdating(true)
    setError(null)
    const send = (req: Parameters<Navigator["requestKernel"]>[1]) => navigator.requestKernel(kernelId, req)

    const finishSuccess = () => {
      if (!mountedRef.current) return
      inFlightRef.current = false
      setUpdating(false)
      onUpdatedRef.current?.()
    }

    const finishError = (message: string) => {
      if (!mountedRef.current) return
      inFlightRef.current = false
      setUpdating(false)
      setError(message)
    }

    const retryOrFail = (requestId: string, failedPolls: number, message = UNCONFIRMED_UPDATE_ERROR) => {
      if (!mountedRef.current) return
      if (failedPolls + 1 >= MAX_FAILED_POLLS) {
        finishError(message)
        return
      }
      timerRef.current = setTimeout(() => follow(requestId, failedPolls + 1), POLL_MS)
    }

    const follow = (requestId: string, failedPolls = 0) => {
      if (!mountedRef.current) return
      void readStoreInstalls(send).then(
        list => {
          if (!mountedRef.current) return
          const match = list.find(item => item.requestId === requestId)
          if (!match) {
            void send({ GetAppInstallOperation: { request_id: requestId } }).then(
              reply => {
                if (!mountedRef.current) return
                const record = reply as {
                  readonly AppInstallOperationStatus?: {
                    readonly operation?: { readonly phase?: unknown; readonly failure?: unknown }
                  }
                  readonly AppRequestFailed?: { readonly code?: unknown }
                } | null
                const op = record?.AppInstallOperationStatus?.operation
                if (op?.phase === "committed") {
                  finishSuccess()
                  return
                }
                if (op?.phase === "failed") {
                  finishError(progressFailureText(typeof op.failure === "string" ? op.failure : null))
                  return
                }
                if (op?.phase === "cancelled") {
                  finishError("Update cancelled.")
                  return
                }
                if (op && typeof op.phase === "string") {
                  timerRef.current = setTimeout(() => follow(requestId, 0), POLL_MS)
                  return
                }
                const failedCode = typeof record?.AppRequestFailed?.code === "string"
                  ? record.AppRequestFailed.code
                  : null
                if (failedCode && !RETRYABLE_OP_CODES.has(failedCode)) {
                  finishError(progressFailureText(failedCode))
                  return
                }
                retryOrFail(requestId, failedPolls)
              },
              () => retryOrFail(requestId, failedPolls),
            )
            return
          }
          if (match.step === "installed") {
            finishSuccess()
            return
          }
          if (hasEnded(match)) {
            finishError(match.step === "cancelled" ? "Update cancelled." : progressFailureText(match.failure))
            return
          }
          timerRef.current = setTimeout(() => follow(requestId, 0), POLL_MS)
        },
        () => retryOrFail(requestId, failedPolls),
      )
    }

    const startFreshInstall = () => {
      if (!mountedRef.current) return
      const requestId = `app-update-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`
      void installStoreApp(send, { appId, requestId }).then(
        op => {
          if (!mountedRef.current) return
          if (op.phase === "committed") {
            finishSuccess()
            return
          }
          if (op.phase === "failed" || op.phase === "cancelled") {
            finishError(op.phase === "cancelled" ? "Update cancelled." : progressFailureText(op.failure))
            return
          }
          timerRef.current = setTimeout(() => follow(requestId, 0), POLL_MS)
        },
        err => finishError(updateErrorText(err)),
      )
    }

    // If a background update (such as auto_update_incompatible_apps) is already running for this App,
    // follow it to completion instead of starting a conflicting second download.
    void readStoreInstalls(send).then(
      list => {
        if (!mountedRef.current) return
        const active = list.find(item => item.appId === appId && !hasEnded(item))
        if (active) {
          timerRef.current = setTimeout(() => follow(active.requestId, 0), POLL_MS)
          return
        }
        startFreshInstall()
      },
      () => startFreshInstall(),
    )
  }, [navigator, kernelId, appId])

  return { updating, error, startUpdate }
}

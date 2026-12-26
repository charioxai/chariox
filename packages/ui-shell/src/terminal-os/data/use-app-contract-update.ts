// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Triggers a direct Store update for an installed App whose contract is older than the kernel,
// shared by the App's window and its row in Settings > Apps.
import { useCallback, useEffect, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { installStoreApp, readStoreInstalls, type StoreInstallProgress } from "@chariox/terminal-domain/app-store"
import { appInstallFailureReason } from "@chariox/terminal-domain/passkeys/app-install-follow"
import { plainStoreErrorMessage } from "./use-app-store.js"

const POLL_MS = 400
const MAX_FAILED_POLLS = 15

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
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const onUpdatedRef = useRef(onUpdated)
  onUpdatedRef.current = onUpdated

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (timerRef.current !== null) clearTimeout(timerRef.current)
    }
  }, [])

  const startUpdate = useCallback(() => {
    if (!navigator || !appId || updating) return
    setUpdating(true)
    setError(null)
    const requestId = `app-update-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`
    const send = (req: Parameters<Navigator["requestKernel"]>[1]) => navigator.requestKernel(kernelId, req)

    const follow = (failedPolls = 0) => {
      if (!mountedRef.current) return
      void readStoreInstalls(send).then(
        list => {
          if (!mountedRef.current) return
          const match = list.find(item => item.requestId === requestId)
          if (!match) {
            void send({ GetAppInstallOperation: { request_id: requestId } }).then(
              reply => {
                if (!mountedRef.current) return
                const op = (reply as {
                  readonly AppInstallOperationStatus?: {
                    readonly operation?: { readonly phase?: unknown; readonly failure?: unknown }
                  }
                })?.AppInstallOperationStatus?.operation
                if (op?.phase === "failed") {
                  setUpdating(false)
                  setError(progressFailureText(typeof op.failure === "string" ? op.failure : null))
                  return
                }
                if (op?.phase === "cancelled") {
                  setUpdating(false)
                  setError("Update cancelled.")
                  return
                }
                if (op?.phase === "committed") {
                  setUpdating(false)
                  onUpdatedRef.current?.()
                  return
                }
                if (op && typeof op.phase === "string") {
                  timerRef.current = setTimeout(() => follow(0), POLL_MS)
                  return
                }
                setUpdating(false)
                onUpdatedRef.current?.()
              },
              () => {
                if (!mountedRef.current) return
                setUpdating(false)
                onUpdatedRef.current?.()
              },
            )
            return
          }
          if (match.step === "installed") {
            setUpdating(false)
            onUpdatedRef.current?.()
            return
          }
          if (hasEnded(match)) {
            setUpdating(false)
            setError(match.step === "cancelled" ? "Update cancelled." : progressFailureText(match.failure))
            return
          }
          timerRef.current = setTimeout(() => follow(0), POLL_MS)
        },
        () => {
          if (!mountedRef.current) return
          if (failedPolls + 1 >= MAX_FAILED_POLLS) {
            setUpdating(false)
            setError("Could not confirm the update status. Try again.")
            return
          }
          timerRef.current = setTimeout(() => follow(failedPolls + 1), POLL_MS)
        },
      )
    }

    void installStoreApp(send, { appId, requestId }).then(
      op => {
        if (!mountedRef.current) return
        if (op.phase === "committed") {
          setUpdating(false)
          onUpdatedRef.current?.()
          return
        }
        if (op.phase === "failed" || op.phase === "cancelled") {
          setUpdating(false)
          setError(op.phase === "cancelled" ? "Update cancelled." : progressFailureText(op.failure))
          return
        }
        timerRef.current = setTimeout(() => follow(0), POLL_MS)
      },
      err => {
        if (!mountedRef.current) return
        setUpdating(false)
        setError(updateErrorText(err))
      },
    )
  }, [navigator, kernelId, appId, updating])

  return { updating, error, startUpdate }
}

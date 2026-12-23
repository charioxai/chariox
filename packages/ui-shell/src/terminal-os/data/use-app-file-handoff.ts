// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hook for FILES-OPEN-01 drag-drop, OS Open With, and registered Needs You file picker handoff
// into an AppViewWindow. Strictly transmits sanitized basenames and base64 file bytes over `useAction` —
// never raw host paths — and rejects stale/replaced views before sending.
import { useCallback, useRef, useState } from "react"
import { respondToInteractionRequest, type KernelId, type Navigator } from "@chariox/terminal-domain"

import { useAction } from "./use-action.js"
export {
  claimOpenWithDelivery,
  clearOpenWithClaim,
  hasUnpersistedOpenWithReceipts,
  isOpenWithAcked,
  isOpenWithCompleted,
  isOpenWithPersistedAcked,
  markOpenWithAcked,
  markOpenWithCompleted,
  releaseOpenWithClaim,
  resetOpenWithClaimsForTest,
  retryUnpersistedOpenWithReceipts,
  syncOpenWithPendingSnapshot,
  type OpenWithReceiptPersistenceResult,
  type PersistedOpenWithReceipt,
} from "./open-with-receipts.js"

export const MAX_APP_HANDOFF_FILES = 8
export const MAX_APP_HANDOFF_FILE_BYTES = 512 * 1024
export const MAX_APP_HANDOFF_TOTAL_BYTES = 512 * 1024

export type AppFileGestureKind = "drop" | "open_with"

export interface OpenWithDelivery {
  readonly deliveryId: string
  readonly installationId: string
  readonly targetWindowId?: string
  readonly files: readonly File[]
}

export interface PreparedAppFile {
  readonly name: string
  readonly contentsBase64: string
  readonly bytes: number
  readonly mimeType?: string
}

export interface AppFileHandoffLimits {
  readonly maxFiles?: number
  readonly maxFileBytes?: number
  readonly maxTotalBytes?: number
}

export interface AppFileHandoffResult {
  readonly ok: true
  readonly gesture: AppFileGestureKind
  readonly files: readonly { readonly name: string; readonly bytes: number }[]
  readonly grantIds: readonly string[]
  readonly operationId?: string
}

const isRecord = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

/** Strips any directory prefix, control characters, and traversal segments so only a safe basename crosses the wire. */
export function sanitizeExternalFileName(rawName: string): string | null {
  const normalized = rawName.replaceAll("\\", "/")
  const base = normalized.slice(normalized.lastIndexOf("/") + 1).replace(/[\u0000-\u001F\u007F]/g, "").trim()
  if (!base || base === "." || base === ".." || base.includes("..")) return null
  return base.slice(0, 255)
}

function encodeBytesBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== "undefined") return Buffer.from(bytes).toString("base64")
  let binary = ""
  const chunk = 0x8000
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk))
  }
  return btoa(binary)
}

function formatKiB(bytes: number): string {
  return `${Math.max(1, Math.round(bytes / 1024))} KB`
}

/** Validates user-selected files and reads their bytes into path-free base64 payloads. */
export async function prepareAppFileHandoff(
  files: readonly File[],
  limits: AppFileHandoffLimits = {},
): Promise<readonly PreparedAppFile[]> {
  const maxFiles = limits.maxFiles ?? MAX_APP_HANDOFF_FILES
  const maxFileBytes = limits.maxFileBytes ?? MAX_APP_HANDOFF_FILE_BYTES
  const maxTotalBytes = limits.maxTotalBytes ?? MAX_APP_HANDOFF_TOTAL_BYTES

  if (files.length === 0) throw new Error("Choose at least one file to open.")
  if (files.length > maxFiles) throw new Error(`Choose at most ${maxFiles} files at once.`)

  let totalBytes = 0
  const prepared: PreparedAppFile[] = []
  for (const file of files) {
    const safeName = sanitizeExternalFileName(file.name)
    if (!safeName) throw new Error("One of the selected files has an invalid name.")
    if (file.size > maxFileBytes) {
      throw new Error(`${safeName} is larger than ${formatKiB(maxFileBytes)}.`)
    }
    totalBytes += file.size
    if (totalBytes > maxTotalBytes) {
      throw new Error(`The selected files are ${formatKiB(totalBytes)} together; choose at most ${formatKiB(maxTotalBytes)}.`)
    }
    const bytes = new Uint8Array(await file.arrayBuffer())
    if (bytes.byteLength > maxFileBytes) {
      throw new Error(`${safeName} is larger than ${formatKiB(maxFileBytes)}.`)
    }
    const mimeType = typeof file.type === "string" && /^[a-z0-9!#$&^_.+-]+\/[a-z0-9!#$&^_.+-]+$/i.test(file.type.trim())
      ? file.type.trim().toLowerCase()
      : undefined
    prepared.push({
      name: safeName,
      contentsBase64: encodeBytesBase64(bytes),
      bytes: bytes.byteLength,
      ...(mimeType ? { mimeType } : {}),
    })
  }
  return prepared
}

function parseHandoffReply(
  response: unknown,
  expectedKind: "file_grant" | "external_files",
): { readonly grantIds: readonly string[]; readonly operationId?: string } {
  if (!isRecord(response)) {
    throw new Error("The machine returned an unexpected file handoff response.")
  }
  if (isRecord(response.AppRequestFailed)) {
    const code = typeof response.AppRequestFailed.code === "string" && response.AppRequestFailed.code.trim()
      ? response.AppRequestFailed.code.trim()
      : "request_failed"
    throw new Error(`Could not share files with the App (${code}).`)
  }
  if (expectedKind === "file_grant") {
    if (!isRecord(response.AppFileGranted)) {
      throw new Error("The machine did not confirm the file picker grant.")
    }
    const operationId = typeof response.AppFileGranted.operation_id === "string" && response.AppFileGranted.operation_id.trim()
      ? response.AppFileGranted.operation_id.trim()
      : undefined
    // `AppFileGranted.operation_id` answers a pending picker operation — never conflate it with opaque `grant_ids`.
    return { grantIds: [], ...(operationId ? { operationId } : {}) }
  }
  if (!isRecord(response.AppExternalFilesOpened) || !Array.isArray(response.AppExternalFilesOpened.grant_ids)) {
    throw new Error("The machine did not confirm opening the selected files.")
  }
  const grantIds = response.AppExternalFilesOpened.grant_ids.filter((id): id is string => typeof id === "string" && id.trim().length > 0)
  return { grantIds }
}

export function useAppFileHandoff({
  navigator,
  kernelId,
  installationId,
  roomId,
  viewGeneration,
}: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly installationId: string
  readonly roomId?: string | null
  readonly viewGeneration?: string | null
}) {
  const [error, setError] = useState<string | null>(null)
  const bindingRef = useRef({ installationId, viewGeneration: viewGeneration ?? null })
  bindingRef.current.installationId = installationId
  bindingRef.current.viewGeneration = viewGeneration ?? null

  const lastResultRef = useRef<AppFileHandoffResult | null>(null)
  const handoffAction = useAction("app-file.handoff", async (
    files: readonly File[],
    gesture: AppFileGestureKind,
    options?: {
      readonly pendingOperationId?: string
      readonly limits?: AppFileHandoffLimits
      readonly isMountLive?: () => boolean
    },
  ): Promise<void> => {
    const captured = { installationId: bindingRef.current.installationId, viewGeneration: bindingRef.current.viewGeneration }
    const isStillLive = () =>
      bindingRef.current.installationId === captured.installationId
      && bindingRef.current.viewGeneration === captured.viewGeneration
      && (options?.isMountLive ? options.isMountLive() : true)
    lastResultRef.current = null
    setError(null)
    try {
      const prepared = await prepareAppFileHandoff(files, options?.limits)
      // Re-validate the exact live mount immediately BEFORE invoking the kernel (covers close, rebind, and staged promotion while reading arrayBuffer()).
      if (!isStillLive()) {
        return
      }
      const wireFiles = prepared.map(file => ({
        name: file.name,
        contents_base64: file.contentsBase64,
        ...(file.mimeType ? { mime_type: file.mimeType } : {}),
      }))
      const isExplicitPickerAnswer = Boolean(options?.pendingOperationId && roomId)
      const request = isExplicitPickerAnswer
        ? {
          GrantAppFile: {
            session_id: roomId!,
            operation_id: options!.pendingOperationId!,
            files: wireFiles.map(({ name, contents_base64 }) => ({ name, contents_base64 })),
          },
        }
        : {
          OpenAppExternalFiles: {
            installation_id: captured.installationId,
            ...(roomId ? { session_id: roomId } : {}),
            gesture,
            files: wireFiles,
          },
        }
      const response = await navigator.requestKernel(kernelId, request)
      // Drop late replies if the window closed, rebound, or swapped mounts while the kernel call was in flight.
      if (!isStillLive()) {
        return
      }
      const parsed = parseHandoffReply(response, isExplicitPickerAnswer ? "file_grant" : "external_files")
      lastResultRef.current = {
        ok: true,
        gesture,
        files: prepared.map(({ name, bytes }) => ({ name, bytes })),
        grantIds: parsed.grantIds,
        ...(parsed.operationId ? { operationId: parsed.operationId } : {}),
      }
    } catch (caught) {
      if (isStillLive()) {
        setError(caught instanceof Error ? caught.message : "Could not open the selected file.")
      }
    }
  })

  // Registered Needs You file-picker Grant action (rethrows refusal so InteractionCards surfaces it natively).
  const pickerErrorRef = useRef<unknown>(null)
  const grantPickerAction = useAction("app-file.grant-picker", async (
    operationId: string,
    files: readonly { readonly name: string; readonly contentsBase64: string }[],
    isMountLive?: () => boolean,
  ): Promise<void> => {
    pickerErrorRef.current = null
    try {
      if (!roomId) throw new Error("This file request has no active Room.")
      if (isMountLive && !isMountLive()) return
      const wireFiles = files.map(file => {
        const safeName = sanitizeExternalFileName(file.name)
        if (!safeName) throw new Error("One of the selected files has an invalid name.")
        return { name: safeName, contents_base64: file.contentsBase64 }
      })
      const response = await navigator.requestKernel(kernelId, {
        GrantAppFile: {
          session_id: roomId,
          operation_id: operationId,
          files: wireFiles,
        },
      })
      if (isMountLive && !isMountLive()) return
      parseHandoffReply(response, "file_grant")
    } catch (caught) {
      pickerErrorRef.current = caught
      throw caught
    }
  })

  // Registered Needs You file-picker Answer/Decline action (`respondToInteractionRequest`).
  const answerPickerAction = useAction("app-file.answer-picker", async (
    interactionId: string,
    choiceId: string,
    reply?: string,
  ): Promise<void> => {
    pickerErrorRef.current = null
    try {
      if (!roomId) throw new Error("This file request has no active Room.")
      const response = await navigator.requestKernel(
        kernelId,
        respondToInteractionRequest(roomId, interactionId, choiceId, reply ?? null),
      )
      if (!isRecord(response) || !("InteractionResponded" in response)) {
        throw new Error("The machine did not confirm the answer.")
      }
    } catch (caught) {
      pickerErrorRef.current = caught
      throw caught
    }
  })

  const handoffFiles = useCallback(async (
    files: readonly File[],
    gesture: AppFileGestureKind,
    options?: {
      readonly pendingOperationId?: string
      readonly limits?: AppFileHandoffLimits
      readonly isMountLive?: () => boolean
    },
  ): Promise<AppFileHandoffResult | null> => {
    await handoffAction.run(files, gesture, options)
    return lastResultRef.current
  }, [handoffAction])

  const grantPickerFiles = useCallback(async (
    operationId: string,
    files: readonly { readonly name: string; readonly contentsBase64: string }[],
    isMountLive?: () => boolean,
  ): Promise<void> => {
    const ok = await grantPickerAction.run(operationId, files, isMountLive)
    if (!ok && pickerErrorRef.current) throw pickerErrorRef.current
  }, [grantPickerAction])

  const answerPickerInteraction = useCallback(async (
    interactionId: string,
    choiceId: string,
    reply?: string,
  ): Promise<void> => {
    const ok = await answerPickerAction.run(interactionId, choiceId, reply)
    if (!ok && pickerErrorRef.current) throw pickerErrorRef.current
  }, [answerPickerAction])

  const clearError = useCallback(() => setError(null), [])

  return {
    busy: handoffAction.busy || grantPickerAction.busy || answerPickerAction.busy,
    error,
    clearError,
    handoffFiles,
    grantPickerFiles,
    answerPickerInteraction,
  }
}

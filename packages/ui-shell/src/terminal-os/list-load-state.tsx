// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared list load state ("loading" | "failed" | "empty" | "ready") and plain failed-list notice with Try again.
import { ActionButton } from "../design-system/ActionButton.js"
import { useCallback, useSyncExternalStore } from "react"
import { roomsOf, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"

export type ListLoadState = "loading" | "failed" | "empty" | "ready"

export interface ListLoadInputs {
  readonly hasItems: boolean
  readonly loading: boolean
  readonly failed: boolean
}

/**
 * Classifies a list whose items may still be loading, may have failed to load, or may have settled empty.
 * When `hasItems` is true, `"ready"` keeps existing rows on screen while a caller can still check `failed`
 * to show `<ListLoadFailed layout="inline" />` above the kept list.
 */
export function resolveListLoadState({ hasItems, loading, failed }: ListLoadInputs): ListLoadState {
  if (hasItems) return "ready"
  if (loading) return "loading"
  if (failed) return "failed"
  return "empty"
}

const listLoadStyles = `
.terminal-os .list-load-failed {
  display: grid;
  gap: var(--density-gap);
  justify-items: center;
  text-align: center;
  color: var(--muted);
}
.terminal-os .list-load-failed > p {
  margin: 0;
}
.terminal-os .list-load-failed[data-layout="inline"] {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  text-align: left;
}
@media (max-width: 700px) {
  .terminal-os .list-load-failed > button {
    min-height: var(--touch-target);
  }
}
`
warmHeadStyle("list-load-state", listLoadStyles)

const noopSubscribe = () => () => {}

export interface ListLoadFailedProps {
  readonly message: string
  readonly onRetry: () => void
  readonly layout?: "block" | "inline"
  readonly className?: string
  readonly retryAction?: string
  readonly busy?: boolean
  readonly wrapperProps?: Readonly<Record<string, string | undefined>>
  readonly messageProps?: Readonly<Record<string, string | undefined>>
}

/** Plain failed-list notice with a secondary Try again button (stacked in an empty view, or inline above a kept list). */
export function ListLoadFailed({
  message,
  onRetry,
  layout = "block",
  className,
  retryAction,
  busy = false,
  wrapperProps,
  messageProps,
}: ListLoadFailedProps) {
  useHeadStyle("list-load-state", listLoadStyles)
  return (
    <div
      className={className ? `list-load-failed ${className}` : "list-load-failed"}
      role="alert"
      data-layout={layout}
      {...wrapperProps}
    >
      <p {...messageProps}>{message}</p>
      <ActionButton
        kind="secondary"
        data-action={retryAction}
        disabled={busy}
        onClick={onRetry}
      >
        Try again
      </ActionButton>
    </div>
  )
}

export interface DirectoryListState {
  readonly state: ListLoadState
  readonly directoryState: "loading" | "ready" | "failed"
  readonly roomsLoading: boolean
  readonly roomsFailed: boolean
  readonly retry: () => void
}

type DirectoryListNavigator =
  Pick<Navigator, "directoryPhase">
  & Partial<Pick<Navigator, "rooms" | "refreshDirectory" | "reconnectKernel">>

/**
 * Tracks a directory-backed (and optionally per-kernel rooms-backed) list's load state and wires Try again
 * to `navigator.refreshDirectory()` and `navigator.reconnectKernel(...)` for failed kernels.
 */
export function useDirectoryListState(
  navigator: DirectoryListNavigator,
  options: {
    readonly hasItems: boolean
    readonly roomKernels?: readonly OutlineKernel[]
    readonly roomKernelFilter?: string | null
  },
): DirectoryListState {
  const { hasItems, roomKernels, roomKernelFilter = null } = options
  const directoryState = useSyncExternalStore(
    navigator.directoryPhase?.subscribe ?? noopSubscribe,
    () => navigator.directoryPhase?.get().state ?? "ready",
  )

  const roomsSummary = useSyncExternalStore(
    roomKernels && navigator.rooms ? navigator.rooms.subscribe : noopSubscribe,
    () => {
      if (!roomKernels || !navigator.rooms) return "none"
      const state = navigator.rooms.get()
      let loading = false
      let failed = false
      for (const kernel of roomKernels) {
        if (!kernel.availability.listed) continue
        if (roomKernelFilter && kernel.id !== roomKernelFilter) continue
        const phase = roomsOf(state, kernel.id).phase.state
        if (phase === "loading") loading = true
        else if (phase === "failed") failed = true
      }
      return loading ? (failed ? "both" : "loading") : (failed ? "failed" : "none")
    },
  )

  const roomsLoading = roomsSummary === "loading" || roomsSummary === "both"
  const roomsFailed = roomsSummary === "failed" || roomsSummary === "both"

  const retry = useCallback(() => {
    if (navigator.directoryPhase?.get().state === "failed") {
      void Promise.resolve(navigator.refreshDirectory?.()).catch(() => {})
    }
    if (roomKernels && navigator.rooms) {
      const state = navigator.rooms.get()
      for (const kernel of roomKernels) {
        if (!kernel.availability.listed) continue
        if (roomKernelFilter && kernel.id !== roomKernelFilter) continue
        if (roomsOf(state, kernel.id).phase.state === "failed") {
          navigator.reconnectKernel?.(kernel.id as KernelId)
        }
      }
    }
  }, [navigator, roomKernels, roomKernelFilter])

  return {
    state: resolveListLoadState({
      hasItems,
      loading: directoryState === "loading" || roomsLoading,
      failed: directoryState === "failed" || roomsFailed,
    }),
    directoryState,
    roomsLoading,
    roomsFailed,
    retry,
  }
}

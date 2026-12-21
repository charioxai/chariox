import { LocalIpcError, type LocalIpcClient } from "./ipc.js"
import { normalizeBackendProviderId } from "./provider-catalog.js"
import type { WaitingRoomState as RoomListState } from "./waiting-room-types.js"

type BootstrapDefaults = { provider?: string; model?: string; effort?: string }
export type WaitingRoomBootstrapDefaults = BootstrapDefaults

export function createWaitingRoomBootstrapDefaultsController(deps: {
  state(): RoomListState
  ownershipRevision(): number
  isAttached(): boolean
  apply(state: RoomListState): void
  savedPreferences?: (providerId: string) => { model?: string; effort?: string } | undefined
  useConfiguredModel?: boolean
  useConfiguredEffort?: boolean
}) {
  const revision = deps.ownershipRevision()
  const useConfiguredModel = deps.useConfiguredModel ?? true
  const useConfiguredEffort = deps.useConfiguredEffort ?? true
  return {
    apply(defaults: BootstrapDefaults) {
      if (deps.isAttached() || deps.ownershipRevision() !== revision) return
      const state = deps.state()
      const resolvedProvider = defaults.provider ? normalizeBackendProviderId(defaults.provider) : undefined
      const providerChanged = Boolean(resolvedProvider && state.providerId && state.providerId !== resolvedProvider)
      const saved = resolvedProvider ? deps.savedPreferences?.(resolvedProvider) : undefined
      const modelId = useConfiguredModel
        ? (defaults.model ?? (saved?.model ? saved.model : providerChanged ? "default" : undefined))
        : undefined
      const effort = useConfiguredEffort
        ? (defaults.effort ?? (saved?.effort ? saved.effort : providerChanged ? "" : undefined))
        : undefined
      deps.apply({ ...state,
        ...(resolvedProvider ? { providerId: resolvedProvider } : {}),
        ...(modelId !== undefined ? { modelId } : {}),
        ...(effort !== undefined ? { effort } : {}),
      })
    },
  }
}


// Retry this read once after real inventory arrives; relay admission can fail
// while a slow kernel misses heartbeats, before the room list recovers.
export async function readWaitingRoomConfiguredDefaults(
  client: LocalIpcClient,
  read?: (client: LocalIpcClient) => Promise<BootstrapDefaults>,
): Promise<BootstrapDefaults> {
  if (!read) return {}
  let reported = false
  let report!: () => void
  const liveReport = new Promise<void>(resolve => { report = resolve })
  const dispose = client.onKernelEvent?.(event => {
    if (event.event === "room_list_rows_changed") { reported = true; report() }
  })
  let timeout: ReturnType<typeof setTimeout> | undefined
  try {
    try { return await read(client) }
    catch (error) {
      if (!dispose || !(error instanceof LocalIpcError) || !error.retryable
        || !["target_disconnected", "connection_closed", "request_timeout", "write_failed"].includes(error.code ?? "")) throw error
      if (!reported) {
        await Promise.race([liveReport, new Promise<never>((_, reject) => {
          timeout = setTimeout(() => reject(error), 120_000)
          timeout.unref?.()
        })])
      }
      return await read(client)
    }
  } finally {
    if (timeout) clearTimeout(timeout)
    dispose?.()
  }
}

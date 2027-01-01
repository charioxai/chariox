import type { MachineAllocationCapability } from "./machine-allocation-api.js"
import { roomListSessionRecencyMs } from "@chariox/kernel-client/room-list-activity"
import { createRoomListRetainedRows } from "./room-list-retained-rows.js"
import {
  externalProviderSessionPageSessions,
  externalProviderSessionPageState,
} from "@chariox/kernel-client/external-provider-sessions"
import type { RelayStatusView, TerminalView } from "./relay-api.js"
import type { SessionListEntry } from "./sessions.js"
import type { ExternalProviderSessionRecord, ProviderAccountProfile, SliceRecord, RoomListSessionSummary } from "./cli-types.js"
import type { LocalKernelPresence } from "./local-kernel-presence.js"
import { roomListRemoteKernelCanDelete } from "./room-list-remote-rows.js"
import type { RoomListState } from "./room-list-types.js"
import type {
  RemoteKernelView,
  RemoteMachineView,
  KernelInventory,
} from "./kernel-inventory-api.js"
import type { RoomListProjectSummary } from "./room-list-projects.js"
import { roomListProjectsForNavigation } from "./room-list-project-rows.js"
import { LocalIpcError, type LocalIpcClient } from "./ipc.js"

type RoomListInventoryStatus = "loading" | "ready" | "error"
const maximumTrackedKernelInventories = 64

type RoomListRowsChangedPatch = {
  inventoryVersion: string
  structuralVersion: string
  activityRevision: string
  sessions: RoomListSessionSummary[]
  removedSessionIds: string[]
  sessionsTotal?: number
  sessionsNextCursor?: string | null
  projects?: RoomListProjectSummary[]
  removedProjectIds?: string[]
}

type RoomListInventoryRefreshControllerOptions = {
  nowMs?: () => number
  isKernelConnected: () => boolean
  getInventoryStatus: () => RoomListInventoryStatus
  setInventoryStatus: (status: RoomListInventoryStatus) => void
  getRoomListState: () => RoomListState
  getInventory: () => Promise<KernelInventory>
  getSessionPage?: (cursor: string | null, inventoryVersion: string) => Promise<{ sessions: RoomListSessionSummary[]; next_cursor: string | null }>
  isKernelHidden: (kernelId: string) => boolean
  getAvailableSessions: () => SessionListEntry[]
  setAvailableSessions: (sessions: SessionListEntry[]) => void
  getProjects?: () => RoomListProjectSummary[]
  setProjects?: (projects: RoomListProjectSummary[]) => void
  setRelayStatus: (status: RelayStatusView) => void
  setRemoteMachines: (machines: RemoteMachineView[]) => void
  setRemoteKernels: (kernels: RemoteKernelView[]) => void
  setTerminals: (terminals: TerminalView[]) => void
  setSlices: (slices: SliceRecord[]) => void
  setProviderAccountCopyOffers?: (offers: import("@chariox/kernel-client").ProviderAccountCopyOffer[]) => void
  setProviderAccounts?: (profiles: ProviderAccountProfile[]) => void
  setMachineAllocationCapability?: (catalog: MachineAllocationCapability | null | undefined) => void
  getMachineAllocationCapabilityScope?: (inventory: KernelInventory) => string
  shouldApplyWorkspaceInventory?: (inventory: KernelInventory) => boolean
  applyWorkspaceInventory?: (inventory: KernelInventory, client?: LocalIpcClient) => void | Promise<void>
  setLaunchTarget?: (target: KernelInventory["launchTarget"]) => void
  setExternalProviderSessions?: (sessions: ExternalProviderSessionRecord[]) => void
  setExternalProviderSessionsPage?: (page: { hasMore: boolean; nextCursor: string | null }) => void
  reconcileRoomList: (state: RoomListState) => void
  warn?: (message: string, fields: Record<string, unknown>) => void
  formatError?: (error: unknown) => string
  cachedInventories?: readonly KernelInventory[]
  getCacheScopeKey?: () => string
  loadCachedInventories?: () => readonly KernelInventory[]
  directTargetKernelId?: string | null
  getDirectTargetKernelId?: () => string | null | undefined
  persistInventory?: (inventory: KernelInventory) => void
  getLocalKernelPresences?: () => readonly LocalKernelPresence[]
}

export type RoomListInventoryRefreshController = {
  applyWorkspacePreview(inventory: KernelInventory, client: LocalIpcClient): Promise<void>
  applyTransportClosed(): void
  applyRowsChanged(patch: RoomListRowsChangedPatch): void
  applyRelayStatusChanged(status: RelayStatusView): void
  applyRemoteMachinesChanged(machines: RemoteMachineView[]): void
  loadSessionHistory(): Promise<void>
  refreshNow(): Promise<void>
  refresh(): Promise<void>
  invalidate(): void
}

export function createRoomListInventoryRefreshController(
  options: RoomListInventoryRefreshControllerOptions,
): RoomListInventoryRefreshController {
  const formatError = options.formatError ?? ((error: unknown) => error instanceof Error ? error.message : String(error))
  let inventoryVersion: string | null = null
  let activeKernelId: string | null = null
  let machineAllocationCapabilityScope: string | null = null
  let inventoryInvalidated = false
  let transportGeneration = 0
  let rowsBaselinePending = false
  let baselineRefreshInFlightGeneration: number | null = null
  let rowsChangedDuringBaselineVersion: string | null = null
  let activePatchState: {
    kernelId: string
    inventoryVersion: string
    beforeTotal: number
    knownIds: ReadonlySet<string>
    newRowIds: Set<string>
    removedSessionIds: Set<string>
  } | null = null
  let cacheScopeKey = options.getCacheScopeKey?.() ?? null
  let directTargetKernelId = currentDirectTargetKernelId(options)
  const inventoriesByKernel = new Map(
    (options.cachedInventories ?? []).map((inventory) => [inventory.kernelId, inventory]),
  )
  let pendingRefresh: Promise<void> | null = null
  const nowMs = options.nowMs ?? Date.now
  const lastPresenceByKernel = new Map([...inventoriesByKernel.keys()].map(id => [id, nowMs()]))

  const retainedMachines = createRoomListRetainedRows<RemoteMachineView>(row => row.machine_id, options.nowMs ?? Date.now)
  const retainedKernels = createRoomListRetainedRows<RemoteKernelView>(row => row.kernel_id, options.nowMs ?? Date.now)
  const setProjects = (projects: RoomListProjectSummary[]) => {
    const state = options.getRoomListState()
    const focused = state.focus === "project-entry"
      ? roomListProjectsForNavigation(options.getProjects?.(), Boolean(state.showArchivedProjects))[state.projectIndex ?? 0]?.id
      : undefined
    options.setProjects?.(projects)
    if (!focused) return
    const index = roomListProjectsForNavigation(projects, Boolean(state.showArchivedProjects)).findIndex(project => project.id === focused)
    if (index >= 0 && index !== (state.projectIndex ?? 0)) options.reconcileRoomList({ ...state, projectIndex: index })
  }

  const restoreCachedInventory = () => {
    options.setAvailableSessions(visibleSessions(inventoriesByKernel, directTargetKernelId))
    const snapshots = [...inventoriesByKernel.values()].filter(snapshot => !directTargetKernelId || snapshot.kernelId === directTargetKernelId)
    const machines = [...new Map(snapshots.flatMap(snapshot => snapshot.remoteMachines).map(row => [row.machine_id, row])).values()]
    const kernels = [...new Map(snapshots.flatMap(snapshot => snapshot.remoteKernels).map(row => [row.kernel_id, row])).values()]
    options.setRemoteMachines(retainedMachines.restore(machines).map(row => ({ ...row, online: false })))
    options.setRemoteKernels(retainedKernels.restore(kernels).map(row => ({ ...row, accepting_remote_leases: false })))
    const workspaceSnapshots = snapshots.filter(snapshot => options.shouldApplyWorkspaceInventory?.(snapshot) !== false)
    if (workspaceSnapshots.length || !snapshots.length) {
      setProjects([...new Map(workspaceSnapshots.flatMap(snapshot => snapshot.projects ?? []).map(row => [row.id, row])).values()])
    }
  }
  if ((options.cachedInventories?.length ?? 0) > 0) restoreCachedInventory()

  const rememberInventory = (
    inventory: KernelInventory,
    { preserveLoadedHistory = true }: { preserveLoadedHistory?: boolean } = {},
  ) => {
    const previous = inventoriesByKernel.get(inventory.kernelId)
    if (
      preserveLoadedHistory
      && previous?.structuralVersion === inventory.structuralVersion
      && previous.activityRevision === inventory.activityRevision
      && previous.sessions.length > inventory.sessions.length
    ) {
      inventory = { ...inventory, sessions: [...new Map([...previous.sessions, ...inventory.sessions].map(row => [row.id, row])).values()] }
    }
    inventoriesByKernel.delete(inventory.kernelId)
    inventoriesByKernel.set(inventory.kernelId, inventory)
    while (inventoriesByKernel.size > maximumTrackedKernelInventories) {
      let oldestInactiveKernelId: string | undefined
      for (const kernelId of inventoriesByKernel.keys()) {
        if (kernelId !== activeKernelId) {
          oldestInactiveKernelId = kernelId
          break
        }
      }
      if (!oldestInactiveKernelId) {
        break
      }
      inventoriesByKernel.delete(oldestInactiveKernelId)
    }
  }

  const retainDisconnectedRows = () => {
    options.setRemoteMachines(retainedMachines.reconcile([], { authoritative: false }).map(row => ({ ...row, online: false })))
    options.setRemoteKernels(retainedKernels.reconcile([], { authoritative: false }).map(row => ({ ...row, accepting_remote_leases: false })))
  }

  const refreshNow = async () => {
    if (!options.isKernelConnected()) {
      retainDisconnectedRows()
      return
    }
    if (options.getInventoryStatus() !== "ready") {
      options.setInventoryStatus("loading")
    }
    let scopeAttempts = 0
    let deltaRetries = 0
    while (scopeAttempts < 2) {
      refreshProjectionScope()
      const requestedTransportGeneration = transportGeneration
      const requestedCacheScopeKey = cacheScopeKey
      const requestedTargetKernelId = directTargetKernelId
      if (rowsBaselinePending) {
        baselineRefreshInFlightGeneration = requestedTransportGeneration
        rowsChangedDuringBaselineVersion = null
      }
      let snapshot: KernelInventory
      try {
        snapshot = await options.getInventory()
      } catch (error) {
        if (baselineRefreshInFlightGeneration === requestedTransportGeneration) {
          baselineRefreshInFlightGeneration = null
        }
        if (requestedTransportGeneration !== transportGeneration) return
        refreshProjectionScope()
        if (
          requestedCacheScopeKey !== cacheScopeKey
          || requestedTargetKernelId !== directTargetKernelId
        ) {
          scopeAttempts += 1
          options.setInventoryStatus("loading")
          continue
        }
        options.warn?.("room list inventory refresh failed", { error: formatError(error) })
        options.setInventoryStatus("error")
        retainDisconnectedRows()
        options.reconcileRoomList(options.getRoomListState())
        return
      }
      if (baselineRefreshInFlightGeneration === requestedTransportGeneration) {
        baselineRefreshInFlightGeneration = null
      }
      if (requestedTransportGeneration !== transportGeneration) return
      refreshProjectionScope()
      if (
        requestedCacheScopeKey !== cacheScopeKey
        || requestedTargetKernelId !== directTargetKernelId
      ) {
        scopeAttempts += 1
        options.setInventoryStatus("loading")
        continue
      }
      const deltaVersionDuringBaseline = rowsChangedDuringBaselineVersion
      rowsChangedDuringBaselineVersion = null
      if (
        deltaVersionDuringBaseline !== null
        && deltaVersionDuringBaseline !== snapshot.inventoryVersion
        && deltaRetries < 1
      ) {
        deltaRetries += 1
        inventoryInvalidated = true
        continue
      }
      options.setInventoryStatus("ready")
      if (snapshot.providerAccountCopyUnavailable) {
        options.warn?.("login copy discovery unavailable", { kernel_id: snapshot.kernelId })
      }
      const present = new Set([snapshot.kernelId, ...snapshot.remoteKernels.map(row => row.kernel_id), ...(options.getLocalKernelPresences?.() ?? []).map(row => row.kernelId)])
      let pruned = false
      for (const id of inventoriesByKernel.keys()) {
        if (present.has(id)) lastPresenceByKernel.set(id, nowMs())
        else if (nowMs() - (lastPresenceByKernel.get(id) ?? nowMs()) >= 30_000) {
          inventoriesByKernel.delete(id)
          lastPresenceByKernel.delete(id)
          pruned = true
        }
      }
      if (pruned) options.setAvailableSessions(visibleSessions(inventoriesByKernel, directTargetKernelId))
      lastPresenceByKernel.set(snapshot.kernelId, nowMs())
      const previousActiveKernelId = activeKernelId
      const previousInventoryVersion = inventoryVersion
      activeKernelId = snapshot.kernelId
      inventoryVersion = inventoryInvalidated
        ? null
        : inventoriesByKernel.get(snapshot.kernelId)?.inventoryVersion
          ?? (previousActiveKernelId === null ? previousInventoryVersion : null)
      const completingReconnectBaseline = rowsBaselinePending
      inventoryInvalidated = false
      rowsBaselinePending = false
      activePatchState = null
      if (!completingReconnectBaseline && snapshot.inventoryVersion === inventoryVersion) {
        applySupplementalInventory(snapshot)
        options.reconcileRoomList(options.getRoomListState())
        return
      }

      inventoryVersion = snapshot.inventoryVersion
      rememberInventory(snapshot, { preserveLoadedHistory: !completingReconnectBaseline })
      options.persistInventory?.(snapshot)
      options.setAvailableSessions(visibleSessions(inventoriesByKernel, directTargetKernelId))
      applySupplementalInventory(snapshot)
      options.reconcileRoomList(options.getRoomListState())
      return
    }
    options.setInventoryStatus("error")
    options.warn?.("room list inventory scope changed repeatedly during refresh", {
      cache_scope_changed: true,
    })
  }

  const applySupplementalInventory = (snapshot: KernelInventory) => {
    const localPresence = mergeLocalKernelPresence(
      snapshot.remoteMachines,
      snapshot.remoteKernels,
      options.getLocalKernelPresences?.() ?? [],
      snapshot.kernelId,
      inventoriesByKernel,
    )
    options.setRelayStatus(snapshot.relayStatus)
    options.setRemoteMachines(retainedMachines.reconcile(localPresence.machines).map(row => row.displayFreshness ? { ...row, online: false } : row))
    options.setRemoteKernels(retainedKernels.reconcile(localPresence.kernels).map(row => row.displayFreshness ? { ...row, accepting_remote_leases: false } : row).filter((kernel) => (
      !options.isKernelHidden(kernel.kernel_id)
      || Boolean(kernel.displayFreshness)
      || !roomListRemoteKernelCanDelete(kernel)
    )))
    options.setTerminals(snapshot.terminals)
    options.setSlices(snapshot.slices)
    options.setProviderAccountCopyOffers?.(snapshot.providerAccountCopyOffers ?? [])
    options.setProviderAccounts?.(snapshot.providerAccounts ?? [])
    const nextMachineAllocationCapabilityScope = options.getMachineAllocationCapabilityScope?.(snapshot)
      ?? snapshot.kernelId
    if (snapshot.machineAllocationCapability !== undefined) {
      machineAllocationCapabilityScope = nextMachineAllocationCapabilityScope
      options.setMachineAllocationCapability?.(snapshot.machineAllocationCapability)
    } else if (machineAllocationCapabilityScope !== nextMachineAllocationCapabilityScope) {
      machineAllocationCapabilityScope = nextMachineAllocationCapabilityScope
      options.setMachineAllocationCapability?.(undefined)
    }
    if (options.shouldApplyWorkspaceInventory?.(snapshot) !== false) {
      options.applyWorkspaceInventory?.(snapshot)
      options.setLaunchTarget?.(snapshot.launchTarget)
      setProjects(snapshot.projects ?? [])
    }
    const externalProviderSessionsPage = {
      ...(snapshot.externalProviderSessions !== undefined ? { externalProviderSessions: snapshot.externalProviderSessions } : {}),
      ...(snapshot.externalProviderSessionsHasMore !== undefined
        ? { externalProviderSessionsHasMore: snapshot.externalProviderSessionsHasMore }
        : {}),
      ...(snapshot.externalProviderSessionsNextCursor !== undefined
        ? { externalProviderSessionsNextCursor: snapshot.externalProviderSessionsNextCursor }
        : {}),
    }
    options.setExternalProviderSessions?.(externalProviderSessionPageSessions(externalProviderSessionsPage))
    options.setExternalProviderSessionsPage?.(externalProviderSessionPageState(externalProviderSessionsPage))
  }

  const refreshProjectionScope = () => {
    const nextScopeKey = options.getCacheScopeKey?.() ?? null
    const nextDirectTargetKernelId = currentDirectTargetKernelId(options)
    const cacheScopeChanged = nextScopeKey !== cacheScopeKey
    const directTargetChanged = nextDirectTargetKernelId !== directTargetKernelId
    if (!cacheScopeChanged && !directTargetChanged) {
      return
    }
    if (cacheScopeChanged) {
      cacheScopeKey = nextScopeKey
      inventoriesByKernel.clear()
      lastPresenceByKernel.clear()
      for (const inventory of options.loadCachedInventories?.() ?? []) {
        inventoriesByKernel.set(inventory.kernelId, inventory)
        lastPresenceByKernel.set(inventory.kernelId, nowMs())
      }
    }
    directTargetKernelId = nextDirectTargetKernelId
    activeKernelId = null
    inventoryVersion = null
    inventoryInvalidated = true
    rowsBaselinePending = false
    baselineRefreshInFlightGeneration = null
    rowsChangedDuringBaselineVersion = null
    activePatchState = null
    restoreCachedInventory()
  }

  return {
    async loadSessionHistory() {
      await refreshNow()
      if (!options.isKernelConnected() || !activeKernelId) throw new Error("Reconnect the kernel before opening older sessions.")
      const kernelId = activeKernelId
      const generation = transportGeneration
      const initial = inventoriesByKernel.get(kernelId)
      if (!initial || (initial.sessionsTotal ?? initial.sessions.length) <= initial.sessions.length) return
      if (!options.getSessionPage) throw new Error("This client cannot load older sessions. Update Chariox and reopen the session list.")
      for (let attempt = 0; attempt < 3; attempt++) {
        const baseline = inventoriesByKernel.get(kernelId)!
        let cursor: string | null = null
        const cursors = new Set<string>()
        const sessions = new Map<string, RoomListSessionSummary>()
        try {
          do {
            const page = await options.getSessionPage(cursor, baseline.inventoryVersion)
            refreshProjectionScope()
            const inventory = inventoriesByKernel.get(kernelId)
            if (generation !== transportGeneration || kernelId !== activeKernelId) {
              throw new Error("The kernel connection changed. Reopen the session list.")
            }
            if (inventory?.inventoryVersion !== baseline.inventoryVersion) {
              throw new LocalIpcError("list sessions", "Session activity changed during listing", "room_list_changed")
            }
            for (const row of page.sessions) sessions.set(row.id, { ...row, kernel_id: inventory.kernelId, machine_id: inventory.machineId, machine_alias: inventory.machineAlias ?? null })
            cursor = page.next_cursor
            if (cursor !== null && cursors.has(cursor)) throw new Error("The kernel repeated a session page. Reopen the session list.")
            if (cursor !== null) cursors.add(cursor)
          } while (cursor !== null)
          if (baseline.sessionsTotal !== undefined && sessions.size !== baseline.sessionsTotal) throw new Error("The kernel returned an incomplete session list. Reopen the session list.")
          activePatchState = null
          rememberInventory({ ...baseline, sessions: [...sessions.values()] })
          options.setAvailableSessions(visibleSessions(inventoriesByKernel, directTargetKernelId))
          options.reconcileRoomList(options.getRoomListState())
          return
        } catch (error) {
          if (!(error instanceof LocalIpcError) || error.code !== "room_list_changed" || attempt === 2) throw error
          await refreshNow()
        }
      }
    },
    applyTransportClosed() {
      transportGeneration += 1
      rowsBaselinePending = true
      baselineRefreshInFlightGeneration = null
      rowsChangedDuringBaselineVersion = null
      inventoryVersion = null
      inventoryInvalidated = true
      activePatchState = null
      options.setInventoryStatus("loading")
      retainDisconnectedRows()
      options.reconcileRoomList(options.getRoomListState())
    },
    async applyWorkspacePreview(inventory, client) {
      if (inventory.kernelId === activeKernelId) activePatchState = null
      rememberInventory(inventory)
      options.persistInventory?.(inventory)
      options.setAvailableSessions(visibleSessions(inventoriesByKernel, currentDirectTargetKernelId(options)))
      options.setLaunchTarget?.(inventory.launchTarget)
      setProjects(inventory.projects ?? [])
      await options.applyWorkspaceInventory?.(inventory, client)
      options.reconcileRoomList(options.getRoomListState())
    },
    applyRowsChanged(patch) {
      if (!options.isKernelConnected()) {
        return
      }
      refreshProjectionScope()
      const activeInventory = activeKernelId ? inventoriesByKernel.get(activeKernelId) : undefined
      // A row patch cannot establish the initial snapshot. Publishing its
      // sessions would also mistake them for cached display before cold load.
      if (!activeInventory) return
      // A complete post-reconnect row baseline arrives before room_list_changed triggers refreshNow(),
      // has no removals or paging cursor, and carries every Room in sessionsTotal. Any partial delta
      // arriving while snapshot hydration is still pending merges onto known rows instead of wiping them.
      const isCompleteBaselinePatch = rowsBaselinePending
        && baselineRefreshInFlightGeneration !== transportGeneration
        && patch.removedSessionIds.length === 0
        && (patch.removedProjectIds?.length ?? 0) === 0
        && (patch.sessionsNextCursor ?? null) === null
        && (patch.sessionsTotal === undefined || patch.sessions.length >= patch.sessionsTotal)
      const isBaselineReplacement = isCompleteBaselinePatch
      const pendingBaselineMerge = rowsBaselinePending && !isCompleteBaselinePatch
      const isContinuation = !isBaselineReplacement && patch.inventoryVersion === inventoryVersion
      if (
        isContinuation
        && patch.sessions.length === 0
        && patch.removedSessionIds.length === 0
        && (patch.projects?.length ?? 0) === 0
        && (patch.removedProjectIds?.length ?? 0) === 0
        && (patch.sessionsTotal === undefined || patch.sessionsTotal === activeInventory.sessionsTotal)
      ) {
        options.reconcileRoomList(options.getRoomListState())
        return
      }
      if (isBaselineReplacement) {
        rowsBaselinePending = false
        rowsChangedDuringBaselineVersion = null
      } else if (pendingBaselineMerge && baselineRefreshInFlightGeneration === transportGeneration) {
        rowsChangedDuringBaselineVersion = patch.inventoryVersion
      }
      inventoryVersion = patch.inventoryVersion
      options.setInventoryStatus("ready")
      const recentIds = new Set(activeInventory.recentSessionIds ?? activeInventory.sessions.map(row => row.id))
      const continuingPatch = !isBaselineReplacement
        && activePatchState !== null
        && activePatchState.kernelId === activeInventory.kernelId
        && activePatchState.inventoryVersion === patch.inventoryVersion
      if (!continuingPatch) {
        activePatchState = isBaselineReplacement
          ? null
          : {
              kernelId: activeInventory.kernelId,
              inventoryVersion: patch.inventoryVersion,
              beforeTotal: activeInventory.sessionsTotal ?? activeInventory.sessions.length,
              knownIds: new Set(activeInventory.sessions.map(row => row.id)),
              newRowIds: new Set<string>(),
              removedSessionIds: new Set<string>(),
            }
      }
      const beforeTotal = activePatchState?.beforeTotal ?? (activeInventory.sessionsTotal ?? activeInventory.sessions.length)
      const afterTotal = patch.sessionsTotal ?? beforeTotal
      const knownIds = activePatchState?.knownIds ?? new Set(activeInventory.sessions.map(row => row.id))
      for (const row of patch.sessions) {
        if (!knownIds.has(row.id)) activePatchState?.newRowIds.add(row.id)
      }
      for (const removedId of patch.removedSessionIds) {
        activePatchState?.removedSessionIds.add(removedId)
      }
      // The kernel names every row that left its bounded recent window, deleted or merely displaced by a
      // newer Room. The totals tell them apart: a Room that is gone for good makes the total fall short of
      // the known Rooms plus the new ones. With no such shortfall every named row still exists.
      // Split room_list_rows_changed chunks share one inventoryVersion and may carry removedSessionIds before
      // the matching new sessions, so accumulate both across chunks of the same version before checking.
      const newRowCount = activePatchState
        ? activePatchState.newRowIds.size
        : patch.sessions.filter(row => !knownIds.has(row.id)).length
      const historyInvalid = !isBaselineReplacement && beforeTotal + newRowCount > afterTotal
      const previousSessions = historyInvalid
        ? activeInventory.sessions.filter(row => recentIds.has(row.id))
        : activeInventory.sessions
      const removedSessionIds = historyInvalid
        ? [...(activePatchState?.removedSessionIds ?? patch.removedSessionIds)]
        : []
      const sessions = mergeRoomListSessionRows(
        isBaselineReplacement ? [] : previousSessions,
        patch.sessions.map((session) => ({
          ...session,
          kernel_id: activeInventory.kernelId,
          machine_id: activeInventory.machineId,
          machine_alias: activeInventory.machineAlias ?? null,
        })),
        removedSessionIds,
      )
      const nextRecentIds = new Set([...recentIds].filter(id => !patch.removedSessionIds.includes(id)).concat(patch.sessions.map(row => row.id)))
      const nextInventory = {
        ...activeInventory,
        inventoryVersion: patch.inventoryVersion,
        structuralVersion: patch.structuralVersion,
        activityRevision: patch.activityRevision,
        recentSessionIds: sessions.filter(row => nextRecentIds.has(row.id)).map(row => row.id),
        sessionsTotal: afterTotal,
        ...(patch.sessionsNextCursor !== undefined ? { sessionsNextCursor: patch.sessionsNextCursor } : {}),
        sessions,
        projects: patch.projects !== undefined || (patch.removedProjectIds?.length ?? 0) > 0
          ? mergeRoomListProjectRows(
              isBaselineReplacement ? [] : activeInventory.projects ?? [],
              patch.projects ?? [],
              patch.removedProjectIds ?? [],
            )
          : activeInventory.projects ?? [],
      }
      rememberInventory(nextInventory, { preserveLoadedHistory: !historyInvalid && !isBaselineReplacement })
      if (!pendingBaselineMerge) {
        options.persistInventory?.(nextInventory)
      }
      options.setAvailableSessions(visibleSessions(inventoriesByKernel, directTargetKernelId))
      if (options.shouldApplyWorkspaceInventory?.(nextInventory) !== false) {
        setProjects(nextInventory.projects)
      }
      options.reconcileRoomList(options.getRoomListState())
    },
    applyRelayStatusChanged(status) {
      if (!options.isKernelConnected()) {
        return
      }
      refreshProjectionScope()
      options.setRelayStatus(status)
      options.reconcileRoomList(options.getRoomListState())
    },
    applyRemoteMachinesChanged(machines) {
      if (!options.isKernelConnected()) {
        return
      }
      refreshProjectionScope()
      // Until a report names the connected kernel, its own presence cannot be told from a sibling's.
      const localPresence = mergeLocalKernelPresence(
        machines,
        [],
        activeKernelId ? options.getLocalKernelPresences?.() ?? [] : [],
        activeKernelId,
        inventoriesByKernel,
      )
      options.setRemoteMachines(retainedMachines.reconcile(localPresence.machines).map(row => row.displayFreshness ? { ...row, online: false } : row))
      options.reconcileRoomList(options.getRoomListState())
    },
    refreshNow,
    refresh() {
      if (pendingRefresh) {
        return pendingRefresh
      }
      pendingRefresh = refreshNow().finally(() => {
        pendingRefresh = null
      })
      return pendingRefresh
    },
    invalidate() {
      refreshProjectionScope()
      inventoryInvalidated = true
      activePatchState = null
    },
  }
}

function mergeRoomListProjectRows(
  current: readonly RoomListProjectSummary[],
  changed: readonly RoomListProjectSummary[],
  removedIds: readonly string[],
): RoomListProjectSummary[] {
  const removed = new Set(removedIds)
  const byId = new Map(current.filter((project) => !removed.has(project.id)).map((project) => [project.id, project]))
  for (const project of changed) {
    if (!removed.has(project.id)) byId.set(project.id, project)
  }
  return Array.from(byId.values()).sort((left, right) => (
    (right.last_session_activity_at_ms ?? right.updated_at_ms)
    - (left.last_session_activity_at_ms ?? left.updated_at_ms)
  ))
}

function mergedCachedSessions(inventories: Iterable<KernelInventory>): SessionListEntry[] {
  return Array.from(inventories)
    .flatMap((inventory) => inventory.sessions)
    .sort((left, right) => (
      roomListSessionRecencyMs(right) - roomListSessionRecencyMs(left)
      || (left.created_at_ms ?? 0) - (right.created_at_ms ?? 0) || left.id.localeCompare(right.id)
    ))
}

function visibleSessions(
  inventoriesByKernel: ReadonlyMap<string, KernelInventory>,
  directTargetKernelId: string | null | undefined,
): SessionListEntry[] {
  const targetKernelId = directTargetKernelId?.trim()
  if (targetKernelId) {
    const target = inventoriesByKernel.get(targetKernelId)
    return target ? mergedCachedSessions([target]) : []
  }
  return mergedCachedSessions(inventoriesByKernel.values())
}

function currentDirectTargetKernelId(
  options: Pick<
    RoomListInventoryRefreshControllerOptions,
    "directTargetKernelId" | "getDirectTargetKernelId"
  >,
): string | null {
  return (options.getDirectTargetKernelId?.() ?? options.directTargetKernelId)?.trim() || null
}

function mergeLocalKernelPresence(
  machines: readonly RemoteMachineView[],
  kernels: readonly RemoteKernelView[],
  presences: readonly LocalKernelPresence[],
  currentKernelId: string | null,
  inventoriesByKernel: ReadonlyMap<string, KernelInventory>,
): { machines: RemoteMachineView[]; kernels: RemoteKernelView[] } {
  const activePresences = presences.filter((presence) => presence.kernelId !== currentKernelId)
  const kernelsById = new Map(kernels.map((kernel) => [kernel.kernel_id, kernel]))
  for (const presence of activePresences) {
    if (kernelsById.has(presence.kernelId)) {
      continue
    }
    kernelsById.set(presence.kernelId, {
      kernel_id: presence.kernelId,
      machine_id: presence.machineId,
      machine_alias: presence.machineAlias ?? null,
      capabilities: ["kernel_ws", "local_presence"],
      local_session_count: inventoriesByKernel.get(presence.kernelId)?.sessions.length ?? 0,
    })
  }

  const localKernelCountByMachine = new Map<string, number>()
  for (const presence of presences) {
    localKernelCountByMachine.set(
      presence.machineId,
      (localKernelCountByMachine.get(presence.machineId) ?? 0) + 1,
    )
  }
  const machinesById = new Map(machines.map((machine) => [machine.machine_id, machine]))
  for (const presence of activePresences) {
    const existing = machinesById.get(presence.machineId)
    const localKernelCount = localKernelCountByMachine.get(presence.machineId) ?? 1
    machinesById.set(presence.machineId, existing
      ? { ...existing, online: true, kernel_count: Math.max(existing.kernel_count, localKernelCount) }
      : {
          machine_id: presence.machineId,
          machine_alias: presence.machineAlias ?? null,
          display_name: presence.machineAlias ?? presence.machineId,
          trust_status: "approved",
          online: true,
          pending: false,
          kernel_count: localKernelCount,
        })
  }
  return { machines: [...machinesById.values()], kernels: [...kernelsById.values()] }
}

function mergeRoomListSessionRows<T extends SessionListEntry>(
  current: T[],
  changed: T[],
  removedIds: string[],
): T[] {
  const removed = new Set(removedIds)
  const changedById = new Map(changed.map((session) => [session.id, session]))
  const merged = current
    .filter((session) => !removed.has(session.id))
    .map((session) => changedById.get(session.id) ?? session)
  const existing = new Set(merged.map((session) => session.id))
  for (const session of changed) {
    if (!removed.has(session.id) && !existing.has(session.id)) {
      merged.push(session)
    }
  }
  return merged
}

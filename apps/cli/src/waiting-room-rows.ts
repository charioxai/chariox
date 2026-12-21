import { catalogModelOptions, providerCatalogIsLocalFallback, type ProviderCatalog } from "./provider-catalog.js"
import type { SessionListEntry } from "./sessions.js"
import { DEFAULT_THEME_REGISTRY, themeLabel, type ThemeRegistry } from "./theme-registry.js"
import { waitingRoomChoice } from "./waiting-room-choice.js"
import { roomListInventoryPending, roomListRemoteRows } from "./room-list-remote-rows.js"
import {
  roomListSessionRows,
  roomListSessions,
  roomListSessionTitleWidth,
} from "./room-list-session-rows.js"
import {
  roomListExternalProviderSessionRows,
  roomListExternalProviderSessionTitleWidth,
} from "./room-list-external-provider-session-rows.js"
import {
  waitingRoomSliceRows,
  waitingRoomSliceTitleWidth,
} from "./waiting-room-slice-rows.js"
import { waitingRoomStartRows } from "./waiting-room-start-rows.js"
import {
  formatRoomListTerminalTitle,
  roomListTerminalRows,
  roomListTerminals,
} from "./room-list-terminal-rows.js"
import type {
  RoomListRemoteState,
  RoomListRow,
  RoomListState,
  RoomListTargetState,
} from "./room-list-types.js"
import { roomListProjectRows, roomListProjectsForNavigation } from "./room-list-project-rows.js"

export function waitingRoomRows(
  state: RoomListState,
  sessions: SessionListEntry[],
  catalog: ProviderCatalog,
  remote: RoomListRemoteState = {},
  targets?: RoomListTargetState,
  themeRegistry: ThemeRegistry = DEFAULT_THEME_REGISTRY,
) {
  const choice = waitingRoomChoice(state, sessions, catalog, remote)
  const inventoryLoading = roomListInventoryPending(remote, roomListSessions(sessions).length > 0)
    || (providerCatalogIsLocalFallback(catalog)
      && !catalog.unavailable_reason
      && Boolean(remote.relay?.daemon_id))
  const loadingText = waitingRoomLoadingText(remote.loadingFrame)
  const modelOptions = catalogModelOptions(catalog, state.providerId)
  const visibleSessions = roomListSessions(sessions)
  const terminals = roomListTerminals(remote)
  const terminalTitles = terminals.map(formatRoomListTerminalTitle)
  const projects = roomListProjectsForNavigation(remote.projects)
  const titleWidth = Math.max(
    roomListSessionTitleWidth(sessions),
    roomListExternalProviderSessionTitleWidth(remote),
    waitingRoomSliceTitleWidth(remote),
    ...terminalTitles.map((title) => Math.max(0, title.length)),
    "Add New Terminal".length,
    "Provider accounts source".length,
    "Git credentials source".length,
    "Selected repositories".length,
    ...(remote.providerAccounts ?? []).map((profile) => profile.label.length),
    ...projects.map((project) => project.name.length),
  )
  const rows: RoomListRow[] = waitingRoomStartRows(state, choice, {
    modelOptions,
    remote,
    ...(targets ? { targets } : {}),
    inventoryLoading,
    loadingText,
    visibleSessionCount: visibleSessions.length,
    titleWidth,
  })

  if (providerCatalogIsLocalFallback(catalog) && catalog.unavailable_reason) {
    rows.push({ id: "catalog-error", title: "Catalog", value: "Lookup failed · Change Provider or Kernel to retry", titleWidth, indent: 0, focused: false, selectable: false, scrollbar: "" })
  }
  if (inventoryLoading && visibleSessions.length > 0) {
    rows.push({ id: "inventory-refreshing", title: "Inventory", value: "cached/refreshing", titleWidth, indent: 0, focused: false, selectable: false, scrollbar: "" })
  }
  if (projects.length > 0) {
    const ownerKernel = remote.kernels?.find(kernel => kernel.kernel_id === remote.relay?.daemon_id)
    const kernelLabel = ownerKernel?.relay_alias?.trim()
      || ownerKernel?.machine_alias?.trim()
      || remote.relay?.machine_alias?.trim()
      || "Unnamed kernel"
    rows.push(...roomListProjectRows(state, remote.projects, sessions, { inventoryLoading, loadingText, titleWidth, kernelLabel }))
  } else {
    rows.push(...roomListSessionRows(state, sessions, { inventoryLoading, loadingText, titleWidth }))
  }
  rows.push(...roomListExternalProviderSessionRows(state, remote, { inventoryLoading, loadingText, titleWidth }))

  rows.push(
    ...roomListRemoteRows(state, remote, titleWidth),
    ...waitingRoomSliceRows(state, remote, titleWidth),
    ...roomListTerminalRows(state, remote, titleWidth),
    {
      id: "provider-accounts",
      title: "Provider Accounts",
      value: `${remote.providerAccounts?.length ?? 0} profiles · Press Enter`,
      titleWidth,
      indent: 0,
      focused: state.focus === "provider-accounts",
      selectable: true,
      scrollbar: "",
    },
    {
      id: "theme",
      title: "Theme",
      value: themeLabel(state.themeId, themeRegistry),
      titleWidth,
      indent: 0,
      focused: state.focus === "theme",
      selectable: true,
      scrollbar: "",
    },
  )

  return rows
}

function waitingRoomLoadingText(frame = 0) {
  return `loading${".".repeat(Math.abs(frame) % 4)}`
}

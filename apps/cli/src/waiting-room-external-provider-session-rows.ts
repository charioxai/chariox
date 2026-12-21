import {
  externalProviderSessionModifiedLabel,
  externalProviderSessionModeLabel,
  externalProviderSessionPageHasMore,
  externalProviderSessionPageSessions,
  externalProviderSessionSelectionIndex,
  externalProviderSessionTitle,
} from "@chariox/kernel-client/external-provider-sessions"
import type {
  WaitingRoomRemoteState as RoomListRemoteState,
  WaitingRoomRow as RoomListRow,
  WaitingRoomState as RoomListState,
} from "./waiting-room-types.js"

const TITLE_MIN_WIDTH = "Saved provider conversations".length
const PROVIDER_MIN_WIDTH = "Provider".length
const MODE_MIN_WIDTH = "Mode".length
const MODIFIED_MIN_WIDTH = "0000-00-00 00:00 UTC".length

export function waitingRoomExternalProviderSessionRows(
  state: Pick<RoomListState, "focus" | "externalSessionIndex">,
  remote: RoomListRemoteState = {},
  options: {
    inventoryLoading: boolean
    loadingText: string
    titleWidth: number
  },
): RoomListRow[] {
  const sessions = externalProviderSessionPageSessions(remote)
  const selectedIndex = externalProviderSessionSelectionIndex(sessions, {
    selectedExternalProviderSessionIndex: state.externalSessionIndex ?? null,
  })
  if (sessions.length === 0 && options.inventoryLoading) {
    return [{
      id: "external-provider-sessions-loading",
      title: "Saved provider conversations",
      value: options.loadingText,
      titleWidth: options.titleWidth,
      indent: 1,
      focused: false,
      selectable: false,
      scrollbar: "",
    }]
  }
  if (sessions.length === 0) {
    return []
  }

  const providerWidth = Math.max(PROVIDER_MIN_WIDTH, ...sessions.map((session) => session.provider.length))
  const modeWidth = Math.max(MODE_MIN_WIDTH, ...sessions.map((session) => externalProviderSessionModeLabel(session).length))
  const modifiedWidth = Math.max(
    "Modified".length,
    MODIFIED_MIN_WIDTH,
    ...sessions.map((session) => externalProviderSessionModifiedLabel(session).length),
  )
  const rows: RoomListRow[] = [{
    id: "external-provider-session-header",
    title: "Saved provider conversation",
    value: "",
    titleWidth: options.titleWidth,
    columns: [
      columnHeader("Provider", providerWidth),
      columnHeader("Mode", modeWidth),
      columnHeader("Modified", modifiedWidth),
    ],
    indent: 1,
    focused: false,
    selectable: false,
    scrollbar: "",
  }]
  for (const [index, session] of sessions.entries()) {
    rows.push({
      id: `external-session:${session.external_session_id}`,
      title: externalProviderSessionTitle(session),
      value: session.provider,
      titleWidth: options.titleWidth,
      columns: [
        column(session.provider, providerWidth),
        column(externalProviderSessionModeLabel(session), modeWidth),
        column(externalProviderSessionModifiedLabel(session), modifiedWidth),
      ],
      indent: 1,
      focused: state.focus === "external-session" && selectedIndex === index,
      selectable: true,
      scrollbar: "",
    })
  }
  if (externalProviderSessionPageHasMore(remote)) {
    rows.push({
      id: "external-provider-session-more",
      title: "Load older saved conversations",
      value: "",
      titleWidth: options.titleWidth,
      indent: 1,
      focused: state.focus === "external-session-more",
      selectable: true,
      scrollbar: "",
    })
  }
  return rows
}

export function waitingRoomExternalProviderSessionTitleWidth(remote: RoomListRemoteState = {}) {
  return Math.max(
    TITLE_MIN_WIDTH,
    ...externalProviderSessionPageSessions(remote).map((session) => externalProviderSessionTitle(session).length),
  )
}

export function waitingRoomExternalProviderSessions(remote: RoomListRemoteState = {}) {
  return externalProviderSessionPageSessions(remote)
}

function column(value: string, width: number) {
  return value.padEnd(width, " ")
}

function columnHeader(value: string, width: number) {
  return value.padEnd(width, " ")
}

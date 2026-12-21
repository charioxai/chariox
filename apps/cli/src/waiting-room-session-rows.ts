import {
  roomListSessionActivityNextAction,
  roomListSessionActivityHasWork,
  roomListSessionActivityWorkLabel,
  roomListSessionRecencyMs,
  roomListSessionStatusLabel,
  roomListTimestampLabel,
} from "@chariox/kernel-client/room-list-activity"
import { formatSessionHomeKernelLabel } from "@chariox/kernel-client/session-runtime-labels"
import { formatWorkspaceLiveSyncModeCompactLabel } from "@chariox/kernel-client/workspace-live-sync-mode"
import {
  DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT,
  sessionBrowserPreviewSessions,
  sessionBrowserVisibleSessions,
} from "@chariox/kernel-client/session-browser-policy"

import {
  type SessionListEntry,
} from "./sessions.js"
import type {
  WaitingRoomRow as RoomListRow,
  WaitingRoomState as RoomListState,
} from "./waiting-room-types.js"

export const MAX_VISIBLE_WAITING_ROOM_SESSIONS = DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT

const ROOM_LIST_ROW_TITLE_MIN_WIDTH = 24
const ROOM_LIST_STATUS_MIN_WIDTH = "Status".length
const ROOM_LIST_HOME_MIN_WIDTH = "Home".length
const ROOM_LIST_SYNC_MIN_WIDTH = "Sync".length
const ROOM_LIST_WORK_MIN_WIDTH = "Work".length
const ROOM_LIST_NEXT_MIN_WIDTH = "Next".length
const ROOM_LIST_TIMESTAMP_MIN_WIDTH = "0000-00-00 00:00 UTC".length
const ROOM_LIST_MENU_TRAILING_PADDING = 2

export function waitingRoomSessionRows(
  state: Pick<RoomListState, "focus" | "sessionIndex">,
  sessions: SessionListEntry[],
  options: {
    inventoryLoading: boolean
    loadingText: string
    titleWidth: number
  },
): RoomListRow[] {
  const visibleSessions = visibleRoomListSessions(sessions)
  const previewSessions = previewRoomListSessions(sessions)
  const sessionWindow = { start: 0, count: previewSessions.length }
  const sessionScrollbar = renderRoomListScrollbar(sessionWindow.count, previewSessions.length, sessionWindow.start)
  const statusWidth = Math.max(
    ROOM_LIST_STATUS_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionStatus(session).length),
  )
  const homeWidth = Math.max(
    ROOM_LIST_HOME_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionHomeKernelLabel(session).length),
  )
  const syncWidth = Math.max(
    ROOM_LIST_SYNC_MIN_WIDTH,
    ...visibleSessions.map((session) =>
      formatWorkspaceLiveSyncModeCompactLabel(session.workspace_live_sync_mode).length
    ),
  )
  const workWidth = Math.max(
    ROOM_LIST_WORK_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionWork(session).length),
  )
  const nextWidth = Math.max(
    ROOM_LIST_NEXT_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionNext(session).length),
  )
  const lastUsedWidth = Math.max(
    "Last used".length,
    ROOM_LIST_TIMESTAMP_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionTimestamp(session.last_used_at_ms ?? null).length),
  )
  const createdAtWidth = Math.max(
    "Created at".length,
    ROOM_LIST_TIMESTAMP_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionTimestamp(session.created_at_ms ?? null).length),
  )

  if (visibleSessions.length === 0 && options.inventoryLoading) {
    return [{
      id: "sessions-loading",
      title: "Sessions",
      value: options.loadingText,
      titleWidth: options.titleWidth,
      indent: 1,
      focused: false,
      selectable: false,
      scrollbar: "",
    }]
  }
  if (visibleSessions.length === 0) {
    return [{
      id: "no-sessions",
      title: "No sessions available",
      value: "",
      titleWidth: options.titleWidth,
      indent: 1,
      focused: false,
      selectable: false,
      scrollbar: "",
    }]
  }

  const rows: RoomListRow[] = [{
    id: "session-header",
    title: "Session",
    value: "",
    titleWidth: options.titleWidth,
    columns: [
      formatRoomListColumnHeader("Status", statusWidth),
      formatRoomListColumnHeader("Home", homeWidth),

      formatRoomListColumnHeader("Work", workWidth),
      formatRoomListColumnHeader("Next", nextWidth),
      formatRoomListColumnHeader("Last used", lastUsedWidth),
      formatRoomListColumnHeader("Created at", createdAtWidth),
    ],
    indent: 1,
    focused: false,
    selectable: false,
    scrollbar: "",
  }]

  for (const [offset, session] of previewSessions.entries()) {
    const sessionIndex = visibleSessions.findIndex((candidate) => candidate.id === session.id)
    rows.push({
      id: `session:${session.id}`,
      title: formatRoomListSessionTitle(session),
      value: formatRoomListSessionStatus(session),
      titleWidth: options.titleWidth,
      columns: [
        formatRoomListColumn(formatRoomListSessionStatus(session), statusWidth),
        formatRoomListColumn(formatSessionHomeKernelLabel(session), homeWidth),

        formatRoomListColumn(formatRoomListSessionWork(session), workWidth),
        formatRoomListColumn(formatRoomListSessionNext(session), nextWidth),
        formatRoomListColumn(formatSessionTimestamp(session.last_used_at_ms ?? null), lastUsedWidth),
        formatRoomListColumn(formatSessionTimestamp(session.created_at_ms ?? null), createdAtWidth),
      ],
      indent: 1,
      focused: state.focus === "session" && state.sessionIndex === sessionIndex,
      selectable: true,
      scrollbar: sessionScrollbar[offset] ?? "",
    })
  }
  return rows
}

export function waitingRoomSessionTitleWidth(sessions: SessionListEntry[]) {
  const visibleSessions = visibleRoomListSessions(sessions)
  return Math.max(
    ROOM_LIST_ROW_TITLE_MIN_WIDTH,
    ...visibleSessions.map((session) => Math.max(0, formatRoomListSessionTitle(session).length)),
  )
}

export function waitingRoomMenuMinWidth(sessions: SessionListEntry[]) {
  const visibleSessions = visibleRoomListSessions(sessions)

  const statusWidth = Math.max(
    ROOM_LIST_STATUS_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionStatus(session).length),
  )
  const homeWidth = Math.max(
    ROOM_LIST_HOME_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionHomeKernelLabel(session).length),
  )
  const syncWidth = Math.max(
    ROOM_LIST_SYNC_MIN_WIDTH,
    ...visibleSessions.map((session) =>
      formatWorkspaceLiveSyncModeCompactLabel(session.workspace_live_sync_mode).length
    ),
  )
  const workWidth = Math.max(
    ROOM_LIST_WORK_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionWork(session).length),
  )
  const nextWidth = Math.max(
    ROOM_LIST_NEXT_MIN_WIDTH,
    ...visibleSessions.map((session) => formatRoomListSessionNext(session).length),
  )
  const lastUsedWidth = Math.max(
    "Last used".length,
    ROOM_LIST_TIMESTAMP_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionTimestamp(session.last_used_at_ms ?? null).length),
  )
  const createdAtWidth = Math.max(
    "Created at".length,
    ROOM_LIST_TIMESTAMP_MIN_WIDTH,
    ...visibleSessions.map((session) => formatSessionTimestamp(session.created_at_ms ?? null).length),
  )
  const titleWidth = computeSessionTitleWidth(sessions)

  const titleWidthSpace = Math.max(0, titleWidth - 1)
  const rowColumns = [
    formatRoomListColumnHeader("Status", statusWidth),
    formatRoomListColumnHeader("Home", homeWidth),
    formatRoomListColumnHeader("Sync", syncWidth),
    formatRoomListColumnHeader("Work", workWidth),
    formatRoomListColumnHeader("Next", nextWidth),
    formatRoomListColumnHeader("Last used", lastUsedWidth),
    formatRoomListColumnHeader("Created at", createdAtWidth),
  ]
  const row = ` ${"  ".repeat(1)}${"Session".padEnd(titleWidthSpace, " ")} ${rowColumns.join("  ")}${" ".repeat(ROOM_LIST_MENU_TRAILING_PADDING)}`
  return row.length
}

export function waitingRoomMenuTrailingPadding() {
  return ROOM_LIST_MENU_TRAILING_PADDING
}

export function waitingRoomSessions(sessions: SessionListEntry[]) {
  return visibleRoomListSessions(sessions)
}

export function waitingRoomPreviewSessions(sessions: SessionListEntry[]) {
  return previewRoomListSessions(sessions)
}

export function sessionLastActiveMs(session: SessionListEntry) {
  return roomListSessionRecencyMs(session)
}

function visibleRoomListSessions(sessions: SessionListEntry[]) {
  return sessionBrowserVisibleSessions(sessions)
}

function previewRoomListSessions(sessions: SessionListEntry[]) {
  return sessionBrowserPreviewSessions(sessions, DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT)
}

function computeSessionTitleWidth(sessions: SessionListEntry[]) {
  const visibleSessions = visibleRoomListSessions(sessions)
  return Math.max(
    ROOM_LIST_ROW_TITLE_MIN_WIDTH,
    ...visibleSessions.map((session) => Math.max(0, formatRoomListSessionTitle(session).length)),
  )
}

function renderRoomListScrollbar(visibleCount: number, totalCount: number, start: number) {
  if (visibleCount === 0 || totalCount <= visibleCount) {
    return []
  }
  const thumbSize = Math.max(1, Math.round((visibleCount * visibleCount) / totalCount))
  const maxThumbOffset = Math.max(0, visibleCount - thumbSize)
  const thumbOffset = totalCount === visibleCount
    ? 0
    : Math.round((start * maxThumbOffset) / Math.max(1, totalCount - visibleCount))
  return Array.from({ length: visibleCount }, (_, index) => (
    index >= thumbOffset && index < thumbOffset + thumbSize ? "#" : "|"
  ))
}

function formatRoomListSessionTitle(session: SessionListEntry) {
  const label = session.alias ? `${session.id} (${session.alias})` : session.id
  return sessionHasActiveWork(session) ? `* ${label}` : label
}

function formatRoomListSessionStatus(session: SessionListEntry) {
  return roomListSessionStatusLabel(session)
}

function formatRoomListSessionNext(session: SessionListEntry) {
  return roomListSessionActivityNextAction(session) ?? "-"
}

function formatRoomListSessionWork(session: SessionListEntry) {
  return roomListSessionActivityWorkLabel(session.activity)
}

function sessionHasActiveWork(session: SessionListEntry) {
  return roomListSessionActivityHasWork(session.activity)
}

function formatSessionTimestamp(value: number | null) {
  return roomListTimestampLabel(value, { missingLabel: "—" })
}

function formatRoomListColumnHeader(label: string, width: number) {
  return label.padEnd(width, " ")
}

function formatRoomListColumn(value: string, width: number) {
  return value.padEnd(width, " ")
}

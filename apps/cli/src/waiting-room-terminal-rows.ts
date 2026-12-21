import type {
  WaitingRoomRemoteState as RoomListRemoteState,
  WaitingRoomRow as RoomListRow,
  WaitingRoomState as RoomListState,
  WaitingRoomTerminal as RoomListTerminal,
  WaitingRoomTerminalType as RoomListTerminalType,
} from "./waiting-room-types.js"

export function waitingRoomTerminalRows(
  state: Pick<RoomListState, "focus" | "terminalIndex">,
  remote: Pick<RoomListRemoteState, "terminals">,
  titleWidth: number,
): RoomListRow[] {
  const terminals = remoteTerminals(remote)
  const typeWidth = Math.max(
    "Type".length,
    ...terminals.map((terminal) => formatTerminalType(terminal.terminal_type).length),
  )
  const rows: RoomListRow[] = [
    {
      id: "terminals-header",
      title: "Terminals",
      value: "",
      titleWidth,
      indent: 0,
      focused: false,
      selectable: false,
      scrollbar: "",
    },
    {
      id: "terminal-columns",
      title: "Terminal ID",
      value: "",
      titleWidth,
      columns: [formatColumnHeader("Type", typeWidth)],
      indent: 1,
      focused: false,
      selectable: false,
      scrollbar: "",
    },
  ]

  for (const [index, terminal] of terminals.entries()) {
    rows.push({
      id: `terminal:${terminal.terminal_id}`,
      title: formatTerminalTitle(terminal),
      value: formatTerminalType(terminal.terminal_type),
      titleWidth,
      columns: [formatColumn(formatTerminalType(terminal.terminal_type), typeWidth)],
      indent: 1,
      focused: state.focus === "terminal" && state.terminalIndex === index,
      selectable: true,
      scrollbar: "",
    })
  }

  rows.push({
    id: "add-terminal",
    title: "Add New Terminal",
    value: "Press Enter",
    titleWidth,
    indent: 1,
    focused: state.focus === "add-terminal",
    selectable: true,
    scrollbar: "",
  })

  return rows
}

export function waitingRoomTerminals(remote: Pick<RoomListRemoteState, "terminals">) {
  return remoteTerminals(remote)
}

export function formatWaitingRoomTerminalTitle(terminal: RoomListTerminal) {
  return formatTerminalTitle(terminal)
}

export function formatWaitingRoomTerminalType(value: RoomListTerminalType) {
  return formatTerminalType(value)
}

function remoteTerminals(remote: Pick<RoomListRemoteState, "terminals">) {
  return remote.terminals ?? []
}

function formatTerminalTitle(terminal: RoomListTerminal) {
  const label = terminal.alias ? `${terminal.terminal_id} (${terminal.alias})` : terminal.terminal_id
  return terminal.revoked ? `${label} (revoked)` : label
}

function formatTerminalType(value: RoomListTerminalType) {
  switch (value) {
    case "web":
      return "Web terminal"
    case "ios":
      return "iOS terminal"
    case "android":
      return "Android terminal"
    case "cli":
    default:
      return "CLI"
  }
}

function formatColumnHeader(label: string, width: number) {
  return label.padEnd(width, " ")
}

function formatColumn(value: string, width: number) {
  return value.padEnd(width, " ")
}

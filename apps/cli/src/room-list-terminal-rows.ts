import type {
  RoomListRemoteState,
  RoomListRow,
  RoomListState,
  RoomListTerminal,
  RoomListTerminalType,
} from "./room-list-types.js"

export function roomListTerminalRows(
  state: Pick<RoomListState, "focus" | "terminalIndex">,
  remote: Pick<RoomListRemoteState, "terminals">,
  titleWidth: number,
): RoomListRow[] {
  const terminals = roomListTerminals(remote)
  const typeWidth = Math.max(
    "Type".length,
    ...terminals.map((terminal) => formatRoomListTerminalType(terminal.terminal_type).length),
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
      columns: [formatRoomListColumnHeader("Type", typeWidth)],
      indent: 1,
      focused: false,
      selectable: false,
      scrollbar: "",
    },
  ]

  for (const [index, terminal] of terminals.entries()) {
    rows.push({
      id: `terminal:${terminal.terminal_id}`,
      title: formatRoomListTerminalTitle(terminal),
      value: formatRoomListTerminalType(terminal.terminal_type),
      titleWidth,
      columns: [formatRoomListColumn(formatRoomListTerminalType(terminal.terminal_type), typeWidth)],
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

export function roomListTerminals(remote: Pick<RoomListRemoteState, "terminals">) {
  return remote.terminals ?? []
}

export function formatRoomListTerminalTitle(terminal: RoomListTerminal) {
  const label = terminal.alias ? `${terminal.terminal_id} (${terminal.alias})` : terminal.terminal_id
  return terminal.revoked ? `${label} (revoked)` : label
}

export function formatRoomListTerminalType(value: RoomListTerminalType) {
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

function formatRoomListColumnHeader(label: string, width: number) {
  return label.padEnd(width, " ")
}

function formatRoomListColumn(value: string, width: number) {
  return value.padEnd(width, " ")
}

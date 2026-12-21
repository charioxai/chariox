import { waitingRoomMenuTrailingPadding as menuTrailingPadding } from "./waiting-room-session-rows.js"
import type { WaitingRoomRow as RoomListRow } from "./waiting-room-types.js"

export function formatWaitingRoomMenuRow(row: RoomListRow, maxWidth = Number.POSITIVE_INFINITY) {
  const prefix = row.focused ? ">" : " "
  const indent = "  ".repeat(row.indent)
  const titleWidth = Math.min(Math.max(24, row.titleWidth ?? 24),
    Number.isFinite(maxWidth) ? Math.max(8, Math.floor(maxWidth / 2)) : Number.POSITIVE_INFINITY)
  const value = row.columns ? ` ${row.columns.join("  ")}` : row.value ? ` ${row.value}` : ""
  const scrollbar = row.scrollbar ? `  ${row.scrollbar}` : ""
  const titleWidthSpace = Math.max(0, titleWidth - row.indent)
  const content = `${prefix} ${indent}${truncateLine(row.title, titleWidthSpace).padEnd(titleWidthSpace, " ")}${value}${scrollbar}${" ".repeat(menuTrailingPadding())}`
  return truncateLine(content, maxWidth)
}

function truncateLine(value: string, maxWidth: number) {
  const width = Math.floor(maxWidth)
  if (!Number.isFinite(width) || width <= 0 || value.length <= width) {
    return value
  }
  if (width <= 3) {
    return ".".repeat(width)
  }
  return `${value.slice(0, width - 3)}...`
}

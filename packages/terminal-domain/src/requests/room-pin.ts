// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Protocol 588: Room stars live in the kernel alongside Project stars. */
export function roomPinRequest(roomId: string, pinned: boolean) {
  return { request: { SetRoomPinned: { session_id: roomId, pinned } }, confirmation: "RoomPinned", field: "session" }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room's name, and ending or deleting it, are the kernel's: the client asks and waits for the kernel's own confirmation.
export type RoomChange =
  | { readonly kind: "rename"; readonly alias: string }
  | { readonly kind: "archive" }
  | { readonly kind: "delete" }

/** The request for a change and the reply variant that confirms it. */
export function roomChangeRequest(roomId: string, change: RoomChange): { readonly request: Record<string, unknown>; readonly confirmation: string } {
  switch (change.kind) {
    case "rename": return { request: { AliasSession: { session_id: roomId, alias: change.alias } }, confirmation: "SessionAliased" }
    case "archive": return { request: { EndSession: { session_id: roomId } }, confirmation: "SessionEnded" }
    case "delete": return { request: { DeleteSession: { session_ref: roomId, workspace_id: null } }, confirmation: "SessionDeleted" }
  }
}

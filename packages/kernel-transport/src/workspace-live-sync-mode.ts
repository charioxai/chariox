// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type WorkspaceLiveSyncModeRequestInput = "off" | "managed" | "tracked" | "unrestricted"
export type WorkspaceLiveSyncModeProtocolValue = "managed" | "tracked" | "unrestricted"

export function workspaceLiveSyncModeProtocolValue(
  mode: WorkspaceLiveSyncModeRequestInput,
): WorkspaceLiveSyncModeProtocolValue {
  return mode === "off" ? "unrestricted" : mode
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// OWNER-20: discontinued. Runtime code remains for existing state; never expose controls.
export const workspaceLiveSyncUiEnabled = false
type WorkspaceLiveSyncMode = "managed" | "tracked" | "unrestricted"

export function normalizeWorkspaceLiveSyncMode(value: unknown): WorkspaceLiveSyncMode | null {
  if (typeof value !== "string") return null
  const normalized = value.trim().toLowerCase()
  if (normalized === "managed") return "managed"
  if (normalized === "tracked") return "tracked"
  if (normalized === "off" || normalized === "unrestricted") return "unrestricted"
  return null
}

export function formatWorkspaceLiveSyncMode(mode: WorkspaceLiveSyncMode): string {
  return mode === "unrestricted" ? "off" : mode
}

export function formatWorkspaceLiveSyncModeLabel(mode: WorkspaceLiveSyncMode | null | undefined): string {
  if (!mode) {
    return "config default"
  }
  if (mode === "unrestricted") {
    return "off (no file mirroring; other repositories unrestricted)"
  }
  return `${mode} (selected workspace/worktree only; other repositories unrestricted)`
}

export function formatWorkspaceLiveSyncModeChangeMessage(mode: WorkspaceLiveSyncMode): string {
  if (mode === "unrestricted") {
    return "current session workspace live sync disabled; other repositories remain unrestricted"
  }
  return `current session workspace live sync set to ${formatWorkspaceLiveSyncModeLabel(mode)}`
}

export function formatWorkspaceLiveSyncDefaultModeChangeMessage(mode: WorkspaceLiveSyncMode): string {
  if (mode === "unrestricted") {
    return "default workspace live sync for new sessions disabled; other repositories remain unrestricted"
  }
  return `default workspace live sync for new sessions set to ${formatWorkspaceLiveSyncModeLabel(mode)}`
}

export function formatWorkspaceLiveSyncModeTitle(mode: WorkspaceLiveSyncMode): string {
  return mode === "unrestricted"
    ? "workspace live sync off: other repositories unrestricted"
    : `workspace live sync ${mode}: selected workspace/worktree only; other repositories unrestricted`
}

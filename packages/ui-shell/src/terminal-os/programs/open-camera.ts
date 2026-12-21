// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Built-in Camera App ID shared with the phone lock-screen camera shortcut (row 1156). */
export const CAMERA_APP_ID = "com.chariox.camera"

export interface CameraAppCandidate {
  readonly installationId: string
  readonly appId: string
  readonly name?: string | null
  readonly active?: unknown
}

export interface CameraAppTarget {
  readonly installationId: string
  readonly name: string
}

/** Locate the active built-in Camera App installation on a machine, or null when unavailable. */
export function findCameraApp(installations: readonly CameraAppCandidate[] | null | undefined): CameraAppTarget | null {
  if (!installations) return null
  const match = installations.find(inst => inst.appId === CAMERA_APP_ID && (inst.active === undefined || inst.active !== null))
  if (!match) return null
  return {
    installationId: match.installationId,
    name: match.name?.trim() || "Camera",
  }
}

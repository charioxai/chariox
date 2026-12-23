// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { editableImageBytes } from "./limits.js"
import type { EditorHistory } from "./history.js"
/** Local editor memory only. Original pixels never enter attachment metadata. */
export type ScreenshotVersion = {
  readonly original: Blob
  readonly file: File
  readonly version: number
  readonly sourceUrl: string
  readonly originalFilename: string
  /** Undo/redo states, kept so re-editing the chip continues the same history. */
  readonly history?: EditorHistory
}
export function originalScreenshot(file: File, sourceUrl: string): ScreenshotVersion {
  if (file.type !== "image/png" || file.size > editableImageBytes) throw new Error("Invalid screenshot image")
  return originalImage(file, sourceUrl)
}
export function originalImage(file: File, sourceUrl: string): ScreenshotVersion {
  if (!file.type.startsWith("image/")) throw new Error("Unsupported image type")
  return { original: file, file, version: 1, sourceUrl, originalFilename: file.name }
}
export function nextScreenshot(previous: ScreenshotVersion, flat: Blob, history?: EditorHistory): ScreenshotVersion {
  if (flat.type !== "image/png" || flat.size > editableImageBytes) throw new Error("Edited image exceeds attachment limit")
  const version = previous.version + 1, url = new URL(previous.sourceUrl)
  url.searchParams.set("capture_version", String(version))
  url.searchParams.set("edited_at_ms", String(Date.now()))
  const name = previous.originalFilename.replace(/\.[^.]+$/, "") + `-v${version}.png`
  return { ...previous, file: new File([flat], name, { type: "image/png" }), version, sourceUrl: url.href, history }
}
export class ScreenshotVersions {
  private readonly entries = new Map<string, ScreenshotVersion>()
  get(id: string) { return this.entries.get(id) }
  put(id: string, version: ScreenshotVersion) { this.entries.set(id, version) }
  /** An edit replaced the attachment: its new history is a fork that shares the old canvases, so the old entry is forgotten, not disposed. */
  move(from: string, to: string, version: ScreenshotVersion) { this.entries.delete(from); this.entries.set(to, version) }
  remove(id: string) { this.entries.get(id)?.history?.dispose(); this.entries.delete(id) }
  clear() { for (const id of [...this.entries.keys()]) this.remove(id) }
  retain(ids: readonly string[]) {
    const live = new Set(ids)
    for (const id of [...this.entries.keys()]) if (!live.has(id)) this.remove(id)
  }
}

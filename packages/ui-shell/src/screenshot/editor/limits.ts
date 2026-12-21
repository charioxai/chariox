// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const editableImageBytes = 4 * 1024 * 1024
export const editableImagePixels = 16 * 1024 * 1024
export class ImageEditingLimitError extends Error {}
const editableImageTypes = ["image/png", "image/jpeg", "image/webp", "image/gif", "image/svg+xml", "image/avif", "image/bmp", "image/x-icon", "image/vnd.microsoft.icon"]
export function imageEditingLimitReason(bytes: number, pixels = 0, mime?: string): string | null {
  const normalizedMime = mime?.split(";", 1)[0]?.trim().toLowerCase() ?? ""
  if (normalizedMime && !editableImageTypes.includes(normalizedMime)) return "Editing is unavailable for this image format. You can still view and send it."
  const limit = bytes > editableImageBytes ? "4 MiB" : pixels > editableImagePixels ? "16-megapixel" : null
  return limit ? `Editing is unavailable: this image exceeds the ${limit} limit. You can still view and send it.` : null
}

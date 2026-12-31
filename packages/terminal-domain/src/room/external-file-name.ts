// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const MAX_EXTERNAL_FILE_NAME_UTF8_BYTES = 255

function truncateUtf8Bytes(text: string, maxBytes: number): string {
  let bytes = 0
  let out = ""
  for (const ch of text) {
    const code = ch.codePointAt(0)!
    const step = code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code <= 0xffff ? 3 : 4
    if (bytes + step > maxBytes) break
    bytes += step
    out += ch
  }
  return out
}

/** Strips any directory prefix, C0/C1 control characters, and traversal segments, capping to the kernel's 255 UTF-8 byte limit. */
export function sanitizeExternalFileName(rawName: string): string | null {
  const normalized = rawName.replaceAll("\\", "/")
  const stripped = normalized.slice(normalized.lastIndexOf("/") + 1).replace(/[\u0000-\u001F\u007F-\u009F]/g, "").trim()
  const base = truncateUtf8Bytes(stripped, MAX_EXTERNAL_FILE_NAME_UTF8_BYTES).trim()
  if (!base || base === "." || base === "..") return null
  return base
}

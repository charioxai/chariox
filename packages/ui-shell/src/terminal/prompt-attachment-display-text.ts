// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalPromptAttachmentView,
} from "./prompt-attachment-state.js"

/** Native providers keep @file references in prompt text as well as attachment metadata. */
export function promptTextWithoutAttachmentReferences(text: string, attachments: readonly TerminalPromptAttachmentView[]): string {
  const paths = new Set<string>()
  for (const attachment of attachments) {
    try {
      const url = new URL(attachment.id)
      if (url.protocol !== "file:" || url.hostname && url.hostname !== "localhost") continue
      paths.add(attachment.id)
      paths.add(url.pathname)
      try {
        paths.add(decodeURIComponent(url.pathname))
      } catch { /* Preserve raw pathname and file:// URL when percent escapes are malformed. */ }
    } catch { /* Non-file attachments have no native path reference. */ }
  }
  if (!paths.size) return text
  return text.replace(/(^|\s)@(?:"([^"\r\n]+)"|'([^'\r\n]+)'|(\S+))/g,
    (reference, space: string, doubleQuoted: string | undefined, singleQuoted: string | undefined, bare: string | undefined) => {
      if (bare === undefined) return paths.has(doubleQuoted ?? singleQuoted ?? "") ? space : reference
      const { path, trailing } = nativeBareReference(bare)
      return paths.has(path) ? space + trailing : reference
    })
}

/** Splits a bare `@token` the way the kernel's native attachment parser does: trims quotes, then trailing punctuation. */
function nativeBareReference(token: string): { path: string; trailing: string } {
  let start = 0
  let end = token.length
  for (const quote of ['"', "'"]) {
    while (start < end && token[start] === quote) start += 1
    while (end > start && token[end - 1] === quote) end -= 1
  }
  while (end > start && ",.;:!?)".includes(token[end - 1]!)) end -= 1
  return { path: token.slice(start, end), trailing: token.slice(end) }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClipboardPort } from "@chariox/terminal-domain"

export function browserClipboard(source: Pick<Navigator, "clipboard"> | null | undefined): ClipboardPort {
  return {
    writeText(text) {
      let clipboard: Navigator["clipboard"] | undefined
      try {
        clipboard = source?.clipboard
      } catch (error) {
        return Promise.reject(error instanceof Error ? error : new Error(String(error)))
      }
      if (!clipboard || typeof clipboard.writeText !== "function") {
        return Promise.reject(new Error("Clipboard access is unavailable in this browser."))
      }
      try {
        return Promise.resolve(clipboard.writeText(text))
      } catch (error) {
        return Promise.reject(error instanceof Error ? error : new Error(String(error)))
      }
    },
  }
}

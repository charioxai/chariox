// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Text the person copies in an App goes straight to the clipboard while the person's click counts.
// Without a click, nothing is written and no card is raised.
import { coded } from "../../user-app-views/native-app-view.js"

const maxClipboardBytes = 256 * 1024

export function appClipboardText(input: unknown): string | null {
  const text = input !== null && typeof input === "object" && !Array.isArray(input) ? (input as { readonly text?: unknown }).text : null
  if (typeof text !== "string") return null
  if (new TextEncoder().encode(text).length > maxClipboardBytes) return null
  return text
}

export async function writeAppClipboard(input: unknown, page: Document): Promise<{ readonly state: "copied" }> {
  const text = appClipboardText(input)
  if (text === null) throw coded("INVALID_ARGUMENT", "This text cannot be copied from an App")
  if (!page.defaultView?.navigator.userActivation?.isActive) {
    throw coded("CLIPBOARD_NEEDS_CLICK", "Text is copied only when the person clicks in the App")
  }
  const clipboard = page.defaultView?.navigator.clipboard
  if (!clipboard || typeof clipboard.writeText !== "function") {
    throw coded("CLIPBOARD_UNAVAILABLE", "The clipboard is unavailable on this device")
  }
  try {
    await clipboard.writeText(text)
  } catch {
    throw coded("CLIPBOARD_UNAVAILABLE", "The clipboard could not be updated")
  }
  return { state: "copied" }
}

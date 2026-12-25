// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A link the person clicks in a Chariox-signed App opens where Chariox opens its own links: a new tab, or the
// Chariox browser where this screen is the whole device. The click is the person's word, so no card asks again.
import { coded } from "../../user-app-views/native-app-view.js"

const maxLinkBytes = 8 * 1024

/** The machine's rules for a link an App offers: an exact web address with no name, password or hidden characters in it. */
export function appLink(input: unknown): string | null {
  const url = input !== null && typeof input === "object" && !Array.isArray(input) ? (input as { readonly url?: unknown }).url : null
  if (typeof url !== "string" || new TextEncoder().encode(url).length > maxLinkBytes) return null
  if (!/^https?:\/\/[^/]/i.test(url) || /[\s\\\p{Cc}\p{Cf}]/u.test(url)) return null
  try {
    const parsed = new URL(url)
    return parsed.username || parsed.password ? null : parsed.href
  } catch { return null }
}

export async function openAppLink(input: unknown, page: Document, kioskLink: ((href: string) => Promise<boolean>) | null): Promise<{ readonly state: "opened" }> {
  const href = appLink(input)
  if (!href) throw coded("INVALID_ARGUMENT", "This is not a web address an App can open")
  // The App's frame passes the person's click on to the page around it. Without one the App asks by itself.
  if (!page.defaultView?.navigator.userActivation?.isActive) throw coded("LINK_NEEDS_CLICK", "A link opens only when the person clicks it")
  if (kioskLink) {
    if (!await kioskLink(href)) throw coded("LINK_NOT_OPENED", "The link could not be opened")
    return { state: "opened" }
  }
  const link = page.createElement("a")
  link.href = href
  link.target = "_blank"
  link.rel = "noopener noreferrer"
  link.click()
  return { state: "opened" }
}

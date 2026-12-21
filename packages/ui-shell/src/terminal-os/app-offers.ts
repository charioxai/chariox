// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a browser does with an App's offer once the kernel has handed it over. The offer is one-shot and the kernel
// closes its card the moment it is taken, so what the browser could not carry out is kept as a notice with a control
// that works on a fresh click (a link to open, a text to copy, a file to save), never lost with the card.
export type HostOffer = { readonly kind: "clipboard_write"; readonly text: string } | { readonly kind: "open_link"; readonly url: string }
export type OfferNotice =
  | { readonly id: string; readonly kind: "clipboard_write"; readonly text: string }
  | { readonly id: string; readonly kind: "open_link"; readonly url: string }
  | { readonly id: string; readonly kind: "file"; readonly name: string; readonly contentsBase64: string }

/** A tab opened by the click itself, before the kernel answered, so the browser still counts the user's gesture. */
export interface OfferTab { opener: unknown; readonly closed?: boolean; location: { href: string }; close(): void }

export interface OfferBrowser {
  readonly clipboard?: { writeText(text: string): Promise<void> } | undefined
  /** In the kiosk, keep the offer for another click if the clipboard is unavailable. */
  readonly kioskLink?: ((url: string) => Promise<boolean>) | null
  /** Opens the link in a new tab; null when the browser blocked it. */
  readonly open: (url: string) => OfferTab | null
}

function closeQuietly(tab: OfferTab | null): void {
  try { tab?.close() } catch { /* Best-effort cleanup of a reserved tab. */ }
}

/** Carries the offer out; resolves to a notice for whatever the browser refused, and null when it all worked. */
export async function carryOutHostOffer(operationId: string, offer: HostOffer, browser: OfferBrowser, reserved: OfferTab | null = null): Promise<OfferNotice | null> {
  if (offer.kind === "clipboard_write") {
    closeQuietly(reserved)
    try {
      if (!browser.clipboard) throw new Error("no clipboard")
      await browser.clipboard.writeText(offer.text)
      return null
    } catch { return { id: operationId, kind: "clipboard_write", text: offer.text } }
  }
  if (browser.kioskLink) {
    closeQuietly(reserved)
    try {
      return await browser.kioskLink(offer.url) ? null : { id: operationId, ...offer }
    } catch {
      return { id: operationId, ...offer }
    }
  }
  // A reserved tab the person closed while the kernel was answering is no tab: the link is kept for them.
  let tab: OfferTab | null
  try {
    tab = reserved && !reserved.closed ? reserved : reserved ? null : browser.open(offer.url)
  } catch {
    return { id: operationId, kind: "open_link", url: offer.url }
  }
  if (!tab) return { id: operationId, kind: "open_link", url: offer.url }
  try { if (tab === reserved) reserved.location.href = offer.url; tab.opener = null } catch { closeQuietly(reserved); return { id: operationId, kind: "open_link", url: offer.url } }
  return null
}

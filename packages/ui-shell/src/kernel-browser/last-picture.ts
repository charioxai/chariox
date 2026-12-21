// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { pageRuntimeState } from "@chariox/kernel-transport/page-runtime-state"

/** One page of a Browser tab as the kernel names it: a picture belongs to that document at that address only. A tab id is unique to its kernel. */
export type PictureAddress = { tab_id: string; generation: number; document_id: string; url: string }

const kept = 6
const newest = pageRuntimeState("browser-newest-picture-of-kernel", () => new Map<string, string>())
const pictures = pageRuntimeState("browser-last-pictures", () => new Map<string, string>())
const key = (address: PictureAddress) => JSON.stringify([address.tab_id, address.generation, address.document_id, address.url])

/** The newest pictures of the pages the Browser showed: a view that opens on one of them paints it at once (memory only, this page's lifetime). */
export function rememberBrowserPicture(address: PictureAddress, image: string, kernel: string): void {
  if (!image) return
  pictures.delete(key(address)); pictures.set(key(address), image)
  while (pictures.size > kept) pictures.delete(pictures.keys().next().value!)
  if (kernel) {
    newest.delete(kernel); newest.set(kernel, image)
    while (newest.size > kept) newest.delete(newest.keys().next().value!)
  }
}

export const lastBrowserPicture = (address: PictureAddress): string | null => pictures.get(key(address)) ?? null

/** The newest picture of one document of a Tab, at any generation (the owner view's picture of a mirrored page). */
export function lastBrowserPictureOfDocument(tabId: string, documentId: string, url: string): string | null {
  let found: string | null = null
  let bestGeneration = -Infinity
  for (const [address, image] of pictures) {
    const [tab, generation, document, at] = JSON.parse(address) as [string, number, string, string]
    if (tab === tabId && document === documentId && at === url && generation >= bestGeneration) {
      bestGeneration = generation
      found = image
    }
  }
  return found
}

/** The newest picture of a kernel's Browser: what its view paints before it knows which Tab it shows. */
export const newestBrowserPicture = (kernel: string): string | null => newest.get(kernel) ?? null

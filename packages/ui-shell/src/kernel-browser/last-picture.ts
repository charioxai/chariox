// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { pageRuntimeState } from "@chariox/kernel-transport/page-runtime-state"

/** One page of a Browser tab as the kernel names it: a picture belongs to that document at that address only. */
export type PictureAddress = { tab_id: string; generation: number; document_id: string; url: string }
export type PictureSize = { readonly width: number; readonly height: number }

/** Bounded total memory across all cached Browser tab pictures combined (in bytes). */
export const MAX_BROWSER_PICTURE_BYTES = 4 * 1024 * 1024

const MAX_CLOSED_TABS = 256
const MAX_ASPECT_RATIO_DRIFT = 1.05
const MAX_SCALE_DRIFT = 1.15

type StoredPicture = {
  readonly image: string
  readonly bytes: number
  readonly kernel: string
  readonly roomId: string | null
  readonly tabId: string
  readonly generation: number
  readonly documentId: string
  readonly url: string
  readonly size: PictureSize | null
}

type PictureCacheState = {
  readonly pictures: Map<string, StoredPicture>
  readonly newest: Map<string, StoredPicture>
  readonly closedTabs: Set<string>
  totalBytes: number
  suspended: boolean
}

const cache = pageRuntimeState<PictureCacheState>("browser-picture-cache-v2", () => ({
  pictures: new Map<string, StoredPicture>(),
  newest: new Map<string, StoredPicture>(),
  closedTabs: new Set<string>(),
  totalBytes: 0,
  suspended: false,
}))

const key = (kernel: string, address: PictureAddress) =>
  JSON.stringify([kernel, address.tab_id, address.generation, address.document_id, address.url])
const tabKey = (kernel: string, tabId: string) => `${kernel}\0${tabId}`
const newestKey = (kernel: string, roomId: string | null) => JSON.stringify([kernel, roomId])

function validSize(size: PictureSize | null | undefined): PictureSize | null {
  return size && size.width > 0 && size.height > 0 ? { width: size.width, height: size.height } : null
}

/** A cached picture is shown only when it fits the target pane without stretching across a different size or aspect ratio. */
export function pictureFitsPane(pictureSize: PictureSize | null | undefined, paneSize: PictureSize | null | undefined): boolean {
  const pic = validSize(pictureSize)
  const pane = validSize(paneSize)
  if (!pic || !pane) return true
  const picAspect = pic.width / pic.height
  const paneAspect = pane.width / pane.height
  if (Math.max(picAspect / paneAspect, paneAspect / picAspect) > MAX_ASPECT_RATIO_DRIFT) return false
  if (Math.max(pic.width / pane.width, pane.width / pic.width) > MAX_SCALE_DRIFT) return false
  if (Math.max(pic.height / pane.height, pane.height / pic.height) > MAX_SCALE_DRIFT) return false
  return true
}

function removeKey(entryKey: string): void {
  const existing = cache.pictures.get(entryKey)
  if (!existing) return
  cache.pictures.delete(entryKey)
  cache.totalBytes = Math.max(0, cache.totalBytes - existing.bytes)
  const nk = newestKey(existing.kernel, existing.roomId)
  if (cache.newest.get(nk) === existing) cache.newest.delete(nk)
}

/** Suspends browser picture caching and clears all kept pictures immediately when the screen locks or blanks. */
export function setBrowserPicturesSuspended(suspended: boolean): void {
  cache.suspended = suspended
  if (suspended) clearAllBrowserPictures()
}

export const areBrowserPicturesSuspended = (): boolean => cache.suspended

/** Current memory held by all cached Browser tab pictures combined, in bytes. */
export const browserPictureBytes = (): number => cache.totalBytes

/** Drops every cached Browser picture across all machines and tabs (sign-out, screen lock). */
export function clearAllBrowserPictures(): void {
  cache.pictures.clear()
  cache.newest.clear()
  cache.closedTabs.clear()
  cache.totalBytes = 0
}

/** Drops every cached picture of one closed tab and prevents its unmount cleanup from re-saving it. */
export function forgetBrowserTabPictures(kernel: string, tabId: string): void {
  if (!kernel || !tabId) return
  const closed = tabKey(kernel, tabId)
  cache.closedTabs.delete(closed)
  cache.closedTabs.add(closed)
  while (cache.closedTabs.size > MAX_CLOSED_TABS) {
    const oldest = cache.closedTabs.values().next().value
    if (oldest !== undefined) cache.closedTabs.delete(oldest)
  }
  for (const [entryKey, entry] of [...cache.pictures.entries()]) {
    if (entry.kernel === kernel && entry.tabId === tabId) removeKey(entryKey)
  }
  for (const [nk, entry] of [...cache.newest.entries()]) {
    if (entry.kernel === kernel && entry.tabId === tabId) cache.newest.delete(nk)
  }
}

/** Evicts any cached pictures for `(kernel, roomId)` whose tab is no longer present (including tabs closed from elsewhere). */
export function pruneBrowserTabPictures(kernel: string, openTabIds: ReadonlySet<string>, roomId: string | null = null): void {
  if (!kernel) return
  for (const tabId of openTabIds) cache.closedTabs.delete(tabKey(kernel, tabId))
  for (const [, entry] of [...cache.pictures.entries()]) {
    if (entry.kernel === kernel && entry.roomId === roomId && !openTabIds.has(entry.tabId)) forgetBrowserTabPictures(kernel, entry.tabId)
  }
  const nk = newestKey(kernel, roomId)
  const newest = cache.newest.get(nk)
  if (newest && !openTabIds.has(newest.tabId)) forgetBrowserTabPictures(kernel, newest.tabId)
}

/** Drops every cached Browser picture tagged with a closing Room. */
export function forgetBrowserRoomPictures(kernel: string, roomId: string): void {
  if (!kernel || !roomId) return
  for (const [entryKey, entry] of [...cache.pictures.entries()]) {
    if (entry.kernel === kernel && entry.roomId === roomId) removeKey(entryKey)
  }
  cache.newest.delete(newestKey(kernel, roomId))
}

/** The newest pictures of the pages the Browser showed: a view that opens on one of them paints it at once (memory only, this page's lifetime). */
export function rememberBrowserPicture(
  address: PictureAddress,
  image: string,
  kernel: string,
  size?: PictureSize | null,
  roomId: string | null = null,
): void {
  if (cache.suspended || !image || !kernel || !address.tab_id || !address.document_id) return
  if (cache.closedTabs.has(tabKey(kernel, address.tab_id))) return
  const bytes = image.length
  if (bytes > MAX_BROWSER_PICTURE_BYTES) return
  const entryKey = key(kernel, address)
  removeKey(entryKey)
  while (cache.totalBytes + bytes > MAX_BROWSER_PICTURE_BYTES && cache.pictures.size > 0) {
    const oldest = cache.pictures.keys().next().value
    if (oldest === undefined) break
    removeKey(oldest)
  }
  const entry: StoredPicture = {
    image,
    bytes,
    kernel,
    roomId,
    tabId: address.tab_id,
    generation: address.generation,
    documentId: address.document_id,
    url: address.url,
    size: validSize(size),
  }
  cache.pictures.set(entryKey, entry)
  cache.totalBytes += bytes
  const nk = newestKey(kernel, roomId)
  cache.newest.delete(nk)
  cache.newest.set(nk, entry)
}

export function lastBrowserPicture(address: PictureAddress, kernel?: string, paneSize?: PictureSize | null): string | null {
  if (cache.suspended) return null
  if (kernel) {
    const entry = cache.pictures.get(key(kernel, address))
    return entry && pictureFitsPane(entry.size, paneSize) ? entry.image : null
  }
  for (const entry of cache.pictures.values()) {
    if (
      entry.tabId === address.tab_id
      && entry.generation === address.generation
      && entry.documentId === address.document_id
      && entry.url === address.url
      && pictureFitsPane(entry.size, paneSize)
    ) {
      return entry.image
    }
  }
  return null
}

/** The picture for this exact stream generation when cached, else the newest picture of the same tab document on the same machine across generations. */
export function bestBrowserPicture(address: PictureAddress, kernel: string, paneSize?: PictureSize | null): string | null {
  if (cache.suspended || !kernel) return null
  return lastBrowserPicture(address, kernel, paneSize)
    ?? lastBrowserPictureOfDocument(address.tab_id, address.document_id, address.url, kernel, paneSize)
}

/** The newest picture of one document of a Tab, at any generation (scoped to `kernel` when given). */
export function lastBrowserPictureOfDocument(
  tabId: string,
  documentId: string,
  url: string,
  kernel?: string,
  paneSize?: PictureSize | null,
): string | null {
  if (cache.suspended) return null
  let found: string | null = null
  let bestGeneration = -Infinity
  for (const entry of cache.pictures.values()) {
    if (kernel && entry.kernel !== kernel) continue
    if (entry.tabId === tabId && entry.documentId === documentId && entry.url === url && entry.generation >= bestGeneration && pictureFitsPane(entry.size, paneSize)) {
      bestGeneration = entry.generation
      found = entry.image
    }
  }
  return found
}

/** The newest picture of one Browser surface (`kernel`, `roomId`): what its view paints before it knows which Tab it shows, only when it fits the pane size. */
export function newestBrowserPicture(kernel: string, paneSize?: PictureSize | null, roomId: string | null = null): string | null {
  if (cache.suspended || !kernel) return null
  const entry = cache.newest.get(newestKey(kernel, roomId))
  return entry && pictureFitsPane(entry.size, paneSize) ? entry.image : null
}

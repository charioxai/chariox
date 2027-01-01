// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred draft storage index readers used only by lazy IndexedDB draft-blob cleanup (Row 3024).
// Kept off @chariox/terminal-domain's cold entry so esbuild never hoists them into the first-load bundle.
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"

export const draftAttachmentLimitBytes = 2 * 1024 * 1024

interface AttachmentHolder { readonly attachments?: readonly { readonly url?: unknown }[] }
interface StoredRecordShape { readonly principal?: unknown; readonly draft?: AttachmentHolder; readonly recovery?: readonly { readonly draft?: AttachmentHolder }[] }

function draftAttachmentsKey(principal: string, id: string, last = false): ClientStorageKey<readonly string[]> {
  return {
    name: `chariox.os.v1.prompt:${encodeURIComponent(principal)}:${encodeURIComponent(id)}`,
    ...(last ? {} : { perTab: true as const }),
    parse(stored) {
      try {
        const value = JSON.parse(stored) as StoredRecordShape
        if (value.principal !== principal) return undefined
        const urls: string[] = []
        for (const item of value.draft?.attachments ?? []) if (typeof item?.url === "string") urls.push(item.url)
        for (const part of value.recovery ?? []) {
          for (const item of part?.draft?.attachments ?? []) if (typeof item?.url === "string") urls.push(item.url)
        }
        return urls
      } catch { return undefined }
    },
    serialize: () => "",
  }
}

function destinationIndexKey(principal: string): ClientStorageKey<readonly string[]> {
  return {
    name: `chariox.os.v1.prompt-destinations:${encodeURIComponent(principal)}`,
    parse(stored) {
      try {
        const value = JSON.parse(stored) as { principal?: unknown; destinations?: unknown }
        return value.principal === principal && Array.isArray(value.destinations) && value.destinations.every((id): id is string => typeof id === "string")
          ? value.destinations
          : undefined
      } catch { return undefined }
    },
    serialize: () => "",
  }
}

/** All attachment URLs currently referenced by a destination's stored draft, of this tab and the last one saved, or pending recovery parts. */
export const storedDraftAttachmentUrls = (storage: ClientStorage, principal: string, id: string): readonly string[] =>
  [...new Set([false, true].flatMap(last => storage.read(draftAttachmentsKey(principal, id, last)) ?? []))]

/** All destination ids currently indexed for recovery under this principal. */
export const storedDraftDestinations = (storage: ClientStorage, principal: string): readonly string[] =>
  storage.read(destinationIndexKey(principal)) ?? []

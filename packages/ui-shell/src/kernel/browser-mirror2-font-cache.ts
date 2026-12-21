// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MIRROR-P2: subscription-local font retention. A font the viewer already holds is named by its digest (the first 24
// hex characters of the resource id) when a later document uses it, so the bytes of a site's fonts cross the link once.
// Like the sheet dictionary an advertised entry never leaves it before close; later fonts past the bounds use ordinary delivery.
const MAX_BYTES = 16 * 1024 * 1024, MAX_FONTS = 64
export class Mirror2FontCache {
  private readonly blobs = new Map<string, Blob>()
  // Tracks recency separately from Map insertion order so `digests()` stays order-stable for `known_fonts` deduplication.
  private readonly lastUsed = new Map<string, number>()
  private bytes = 0
  private tick = 0
  remember(resourceId: string, blob: Blob): void {
    const digest = resourceId.slice(0, 24)
    if (this.blobs.has(digest) || this.blobs.size >= MAX_FONTS || blob.size > MAX_BYTES - this.bytes) return
    this.blobs.set(digest, blob); this.lastUsed.set(digest, ++this.tick); this.bytes += blob.size
  }
  take(resourceId: string): Blob | undefined {
    const digest = resourceId.slice(0, 24), blob = this.blobs.get(digest)
    if (blob) this.lastUsed.set(digest, ++this.tick)
    return blob
  }
  digests(): string[] { return [...this.blobs.keys()] }
  // Before a new subscription of the same view lists the cache, the least-recently-used unpinned fonts make room for the next page's.
  makeRoom(isPinned?: (digest: string) => boolean): void {
    if (this.blobs.size <= MAX_FONTS / 2 && this.bytes <= MAX_BYTES / 2) return
    const candidates: Array<[string, Blob]> = []
    for (const entry of this.blobs) if (!isPinned?.(entry[0])) candidates.push(entry)
    candidates.sort((a, b) => (this.lastUsed.get(a[0]) ?? 0) - (this.lastUsed.get(b[0]) ?? 0))
    for (const [digest, blob] of candidates) {
      if (this.blobs.size <= MAX_FONTS / 2 && this.bytes <= MAX_BYTES / 2) break
      this.blobs.delete(digest); this.lastUsed.delete(digest); this.bytes -= blob.size
    }
  }
  clear(): void { this.blobs.clear(); this.lastUsed.clear(); this.bytes = 0; this.tick = 0 }
}

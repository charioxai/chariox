// MP-08/MP-10/MP-11: subscription-local immutable sheet retention. Advertised
// digests never leave this dictionary before close, including across credits
// and resets in flight. New sheets fall back to ordinary per-document delivery.
const MAX_BYTES = 8 * 1024 * 1024, MAX_SHEETS = 128
const ENCODER = new TextEncoder()
export class Mirror2SheetCache {
  readonly texts = new Map<string, string>()
  private readonly sizes = new Map<string, number>()
  private bytes = 0
  remember(sheets: Record<string, string> | undefined): void {
    if (!sheets || typeof sheets !== 'object' || Array.isArray(sheets)) return
    for (const [digest, text] of Object.entries(sheets)) {
      if (!digest || typeof text !== 'string' || this.texts.has(digest) || this.texts.size >= MAX_SHEETS) continue
      const bytes = ENCODER.encode(text).length
      if (bytes > MAX_BYTES - this.bytes) continue
      this.texts.set(digest, text); this.sizes.set(digest, bytes); this.bytes += bytes
    }
  }
  digests(): string[] { return [...this.texts.keys()] }
  // A view keeps the cache across the subscriptions of its navigations: before a new one lists it, the oldest entries make
  // room for what that page teaches (nothing a subscription advertised leaves while it runs).
  makeRoom(): void {
    for (const [digest] of this.texts) {
      if (this.texts.size <= MAX_SHEETS / 2 && this.bytes <= MAX_BYTES / 2) break
      this.texts.delete(digest)
      this.bytes -= this.sizes.get(digest) ?? 0
      this.sizes.delete(digest)
    }
  }
  clear(): void { this.texts.clear(); this.sizes.clear(); this.bytes = 0 }
}

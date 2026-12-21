// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MIRROR-P2: what a Browser view keeps across the Mirror subscriptions of its navigations. The page runtime ends a
// subscription when its document is retired and attaches a new one, so a cache owned by the renderer died with each page.
import { Mirror2SheetCache } from './browser-mirror2-sheets.js'
import { Mirror2FontCache } from './browser-mirror2-font-cache.js'
export class Mirror2Retention {
  readonly sheets = new Mirror2SheetCache()
  readonly fonts = new Mirror2FontCache()
  private readonly sheetPins = new Map<symbol, Set<string>>()
  private readonly fontPins = new Map<symbol, Set<string>>()
  private hasPin(map: Map<symbol, Set<string>>, digest: string): boolean {
    for (const set of map.values()) if (set.has(digest)) return true
    return false
  }
  /** Pins sheet/font digests advertised by a running subscription so concurrent tabs cannot evict them. */
  pin(token: symbol, sheets?: readonly string[], fonts?: readonly string[]): void {
    if (sheets?.length) {
      let set = this.sheetPins.get(token)
      if (!set) { set = new Set(); this.sheetPins.set(token, set) }
      for (const digest of sheets) set.add(digest)
    }
    if (fonts?.length) {
      let set = this.fontPins.get(token)
      if (!set) { set = new Set(); this.fontPins.set(token, set) }
      for (const digest of fonts) set.add(digest)
    }
  }
  release(token: symbol): void { this.sheetPins.delete(token); this.fontPins.delete(token) }
  /** A new subscription is about to list the caches: free room for what its pages teach without evicting active pins. */
  begin(): void {
    this.sheets.makeRoom(this.sheetPins.size ? digest => this.hasPin(this.sheetPins, digest) : undefined)
    this.fonts.makeRoom(this.fontPins.size ? digest => this.hasPin(this.fontPins, digest) : undefined)
  }
  clear(): void { this.sheetPins.clear(); this.fontPins.clear(); this.sheets.clear(); this.fonts.clear() }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Import from a web address: the theme file at an address the person typed, read
// without the page's credentials. The appearance editor's chunk loads this on the first import from an address.

/** The most a theme file may hold: the person document's record limit. */
export const themeFileLimit = 256 * 1024

const oversizeError = () => new Error("the theme file is larger than 256 KB")

export async function readThemeAddress(address: string, fetchImpl: typeof fetch = fetch): Promise<string> {
  let url: URL
  try { url = new URL(address) } catch { throw new Error("it is not a web address") }
  if (url.protocol !== "https:" && url.protocol !== "http:") throw new Error("only http and https addresses can be read")
  const response = await fetchImpl(url, { credentials: "omit" })
  if (!response.ok) throw new Error(`the address answered ${response.status}`)
  const declared = response.headers?.get("content-length")
  if (declared !== null && declared !== undefined && /^\s*\d+\s*$/.test(declared)) {
    if (Number(declared) > themeFileLimit) {
      void response.body?.cancel().catch(() => {})
      throw oversizeError()
    }
  }
  if (response.body && typeof response.body.getReader === "function") {
    const reader = response.body.getReader()
    const chunks: Uint8Array[] = []
    let total = 0
    try {
      while (true) {
        const { done, value } = await reader.read()
        if (done) break
        if (!value || value.byteLength === 0) continue
        total += value.byteLength
        if (total > themeFileLimit) {
          await reader.cancel().catch(() => {})
          throw oversizeError()
        }
        chunks.push(value)
      }
    } finally {
      try { reader.releaseLock() } catch { /* reader already released */ }
    }
    const merged = new Uint8Array(total)
    let offset = 0
    for (const chunk of chunks) {
      merged.set(chunk, offset)
      offset += chunk.byteLength
    }
    return new TextDecoder().decode(merged)
  }
  const text = await response.text()
  if (new TextEncoder().encode(text).byteLength > themeFileLimit) throw oversizeError()
  return text
}

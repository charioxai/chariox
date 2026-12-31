// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

export type OutlineFitModule = typeof import("./history-outline-fit.js")

const CHUNK_FETCH_FAILURE = /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module/i

function sameOriginFailedChunkUrl(error: unknown, origin: string | undefined): string | null {
  if (!(error instanceof TypeError) || !CHUNK_FETCH_FAILURE.test(error.message) || !origin) return null
  const match = error.message.match(/https?:\/\/[^\s'"]+/)
  if (!match) return null
  const raw = match[0].replace(/[),.;]+$/, "")
  try {
    const parsed = new URL(raw)
    if (parsed.origin !== origin) return null
    parsed.searchParams.delete("load_retry")
    return parsed.href
  } catch {
    return null
  }
}

function defaultModuleOrigin(): string | undefined {
  try {
    const parsed = new URL(import.meta.url)
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed.origin : undefined
  } catch {
    return undefined
  }
}

function withRetryQuery(url: string, token: number): string {
  const hash = url.indexOf("#")
  const address = hash < 0 ? url : url.slice(0, hash)
  const fragment = hash < 0 ? "" : url.slice(hash)
  return `${address}${address.includes("?") ? "&" : "?"}load_retry=${token}${fragment}`
}

export interface OutlineFitLoader {
  readonly current: () => OutlineFitModule | null
  readonly load: () => Promise<OutlineFitModule>
}

/**
 * Loads `history-outline-fit.js` on demand without leaving a failed import wedged in Chrome's
 * module map: when a fetch fails with a same-origin URL, later retries append a fresh
 * `load_retry=N` query parameter, matching `packages/ui-shell/src/terminal-os/deferred-chunk.ts`.
 */
export function createOutlineFitLoader(options: {
  readonly importChunk?: () => Promise<OutlineFitModule>
  readonly importUrl?: (url: string) => Promise<OutlineFitModule>
  readonly origin?: string | undefined
} = {}): OutlineFitLoader {
  const importChunk = options.importChunk ?? (() => import("./history-outline-fit.js"))
  const importUrl = options.importUrl ?? ((url: string) => import(/* @vite-ignore */ url) as Promise<OutlineFitModule>)
  const origin = "origin" in options ? options.origin : defaultModuleOrigin()
  let loaded: OutlineFitModule | null = null
  let loading: Promise<OutlineFitModule> | null = null
  let failedUrl: string | null = null
  let nextRetryToken = 1

  return {
    current: () => loaded,
    load: () => {
      if (loaded) return Promise.resolve(loaded)
      if (!loading) {
        const attempt = failedUrl
          ? importUrl(withRetryQuery(failedUrl, nextRetryToken++))
          : importChunk()
        const pending = attempt.then(
          module => (loaded = module),
          error => {
            failedUrl ??= sameOriginFailedChunkUrl(error, origin)
            if (loading === pending) loading = null
            throw error
          },
        )
        loading = pending
      }
      return loading
    },
  }
}

export const sharedOutlineFitLoader: OutlineFitLoader = createOutlineFitLoader()

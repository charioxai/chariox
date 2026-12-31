// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// Brings the rules of the press-opened surfaces in a split build, where press-styles.js brings none itself (build.mjs). The place that
// loads such a surface waits for them (withPressStyles), beside the surface's own file. The file must not wait: Safari fails an
// import when two files that load at the same time share one with a top-level await (WebKit bug 242740, repaired in 2026). Nor may it import the rules'
// file: a browser remembers a failed static import for as long as the page lives. This module is part of the first package.
import { loadDeferredChunkWithRetry, notifyChunkLoadFailure, type ChunkImport } from "./deferred-chunk.js"
import type { PressPieces } from "./press-rules.js"
import { installPressStyles, pressStylesInstalled } from "./shell-sheets.js"
import { reportUiError } from "./ui-error.js"

type Pieces = { readonly pressStylePieces: readonly [before: PressPieces, after: PressPieces] }

/** The time to the next try after a number of failures: 2 s, then twice as long each time, at most a minute. */
export const pressStylesPause = (failures: number): number => Math.min(60_000, 1_000 * 2 ** failures)

/** Waits before the next try. A press or the network coming back ends the wait at once. */
export function untilNextTry(failures: number, page: Pick<Window, "addEventListener" | "removeEventListener"> | undefined = globalThis.window): Promise<void> {
  return new Promise(done => {
    const early = ["pointerdown", "online"] as const
    const go = () => {
      clearTimeout(timer)
      for (const name of early) page?.removeEventListener(name, go, true)
      done()
    }
    const timer = setTimeout(go, pressStylesPause(failures))
    for (const name of early) page?.addEventListener(name, go, { capture: true, passive: true })
  })
}

/** Loads the rules and puts them in, however often the fetch fails; `failed` hears of each failure. */
export async function bringPressStyles(
  load: () => Promise<Pieces> = () => loadDeferredChunkWithRetry(() => import("./press-style-pieces.js")),
  wait: (failures: number) => Promise<void> = untilNextTry,
  failed: () => void = () => {},
): Promise<void> {
  for (let failures = 1; ; failures++) {
    try {
      installPressStyles((await load()).pressStylePieces)
      return
    } catch (error) {
      // Once: a file that is gone after a new build is for the build watcher, which offers the reload.
      if (failures === 1) { reportUiError("press-styles", error); notifyChunkLoadFailure() }
      failed()
      await wait(failures)
    }
  }
}

/**
 * Resolves when a surface may open: once the rules are in, so that it is not drawn without them. Rules that do not arrive must
 * not keep it shut: after a failed fetch, or `longestMs` of no answer, it opens without them and gets them when they come.
 */
export function openWhenStyled(load?: () => Promise<Pieces>, wait?: (failures: number) => Promise<void>, longestMs = 8_000): Promise<void> {
  return new Promise(open => {
    const late = setTimeout(open, longestMs)
    const now = () => { clearTimeout(late); open() }
    void bringPressStyles(load, wait, now).then(now)
  })
}

let ready: Promise<void> | undefined

/** Never rejects. */
export const pressStylesReady = (): Promise<void> => ready ??= openWhenStyled()

/** The import of a file that draws a press-opened surface: it answers once the surface's rules are in too. Both are fetched at once. */
export function withPressStyles<M>(load: () => Promise<M>, ready: () => Promise<void> = pressStylesReady, installed: () => boolean = pressStylesInstalled): ChunkImport<M> {
  // Outside a split build the file has just brought the rules itself.
  const beside = async () => { if (!installed()) await ready() }
  return Object.assign(async () => {
    void ready()
    const module = await load()
    await beside()
    return module
  }, { beside })
}

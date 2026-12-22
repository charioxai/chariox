// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chrome aborts what a page is loading when a network interface comes or goes, also from 127.0.0.1, and keeps a failed module for the
// life of the page: only a reload starts such a page. build.mjs writes this file into index.html, so it runs when no other code loads.

/** Sent on the document when the page's code ran but a later part of its start did not load. */
export const startLoadFailedEvent = "chariox:start-load-failed"

const attemptsKey = "chariox.start-reloads"
const screensKey = "chariox.start-reloads.screens"
const gapsMs = [1_000, 2_000, 5_000, 10_000, 20_000, 30_000]
const gapAfter = (attempts: number) => gapsMs[Math.min(attempts, gapsMs.length - 1)]!

/** A request that got no answer or a module that did not load. A refused sign-in and an error in the code are neither. */
export function isFailedLoad(error: unknown): boolean {
  return error instanceof Error && error.name === "TypeError"
    && /failed to fetch|load failed|networkerror|importing a module script failed|error loading dynamically imported module/i.test(error.message)
}

/** Whether a page that could start without a screen it draws on demand is reloaded for it: five times (38 s), then it starts without. */
export function mayReloadForScreens(view: Window): boolean {
  try {
    const reloads = Number(view.sessionStorage.getItem(screensKey)) || 0
    if (reloads >= 5) return false
    view.sessionStorage.setItem(screensKey, String(reloads + 1))
    return true
  } catch { return false }
}

/** Reloads the page, with growing gaps, for as long as its start fails to load. A page that has started is never reloaded. */
export function reloadFailedStart(view: Window & typeof globalThis): void {
  const { document } = view
  let timer: number | undefined
  let started = false
  const read = () => { try { return Number(view.sessionStorage.getItem(attemptsKey)) || 0 } catch { return gapsMs.length } }
  const write = (attempts: number) => { try { view.sessionStorage.setItem(attemptsKey, String(attempts)) } catch { /* read() answers the longest gap */ } }

  const again = () => {
    if (started || timer !== undefined) return
    const attempts = read()
    timer = view.setTimeout(async () => {
      write(attempts + 1)
      // A reload that finds no server would leave the browser's own error page, which nothing here can leave again.
      // One that takes the question and stays silent counts as absent.
      const answers = await view.fetch(view.location.pathname, { cache: "no-store", signal: view.AbortSignal.timeout(10_000) }).then(response => response.ok, () => false)
      timer = undefined
      if (started) return
      if (answers) view.location.reload()
      else again()
    }, gapAfter(attempts))
  }
  const restyle = (link: HTMLLinkElement, attempts: number) => {
    view.setTimeout(() => {
      const next = link.cloneNode() as HTMLLinkElement
      next.addEventListener("error", () => restyle(next, attempts + 1))
      link.replaceWith(next)
    }, gapAfter(attempts))
  }

  const failed = (event: Event) => {
    const target = event.target as Partial<HTMLElement> | null
    if (target?.tagName === "SCRIPT") again()
    else if (target?.tagName === "LINK" && (target as HTMLLinkElement).rel === "stylesheet") restyle(target as HTMLLinkElement, 0)
  }
  document.addEventListener("error", failed, true)
  document.addEventListener(startLoadFailedEvent, again)
  new view.MutationObserver((_, observer) => {
    if (document.documentElement.dataset.terminalBoot !== "ready") return
    started = true
    observer.disconnect()
    view.clearTimeout(timer)
    document.removeEventListener("error", failed, true)
    document.removeEventListener(startLoadFailedEvent, again)
    try { for (const key of [attemptsKey, screensKey]) view.sessionStorage.removeItem(key) } catch { /* nothing was kept */ }
  }).observe(document.documentElement, { attributeFilter: ["data-terminal-boot"] })
}

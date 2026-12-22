// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's page has its fonts by the time its copy can be shown; their bytes follow the first packet. Shown at once, the copy's
// text appears in other fonts and moves when its own arrive. So a page is shown with the fonts its text uses, or after a bounded wait.
export const PREVIEW_FONT_WAIT_MS = 1500 // the kernel's own picture of the page is on screen meanwhile, in the right fonts
export const BLANK_FONT_WAIT_MS = 500 // the previous page, or nothing, is on screen meanwhile

type Wait = { over: boolean; promise: Promise<void>; check: () => void }

export class Mirror2FontWait {
  private waits = new WeakMap<Document, Wait>()
  /** `state`: whether the document's fonts are here; a promise while that is being checked. */
  constructor(private state: (doc: Document) => boolean | Promise<boolean>) {}
  /** Settles once the document has its fonts or has waited `ms` since the first call; undefined when there is nothing to wait for. */
  until(doc: Document, ms: number): Promise<void> | undefined {
    const known = this.waits.get(doc)
    if (known) return known.over ? undefined : known.promise
    if (this.state(doc) === true) return undefined
    let settle!: () => void
    const wait: Wait = { over: false, promise: new Promise<void>(resolve => { settle = resolve }), check: () => {
      if (wait.over) return
      const state = this.state(doc)
      if (state === true) finish()
      else if (state !== false) void state.then(here => { if (here) finish() }, () => {})
    } }
    const finish = (): void => { wait.over = true; clearTimeout(timer); settle() }
    const timer = setTimeout(finish, ms)
    this.waits.set(doc, wait)
    wait.check()
    return wait.promise
  }
  /** Font requirements or font bytes arrived for this document. */
  arrived(doc: Document): void { this.waits.get(doc)?.check() }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The look host of a browser page (on the first load, so it stays small): the shell paints the look copy kept in local storage at once,
// follows it when another tab rewrites it, and hands layout changes and Reset look to the person-doc client (Settings writes through it too), which loads after the
// first render (person-doc-start.ts) and rewrites the copy whenever the merged person document changes. A failure here is a background one
// (UI rule 1): the last look stays painted and the reason is logged.
import { builtInLook, defaultLook, lookOwnerStorageName, lookResetStorageName, lookStorageKey, lookStorageName, resetLookEvent, themes, type PersonLook, type PersonLookBackground } from "@chariox/terminal-os-model"
import type { PersonDocValue, PersonDocWrite, PersonDocWriteContext, PersonLayoutChange, ResolvedPersonDoc } from "@chariox/terminal-domain"

import type { LookHost } from "./look-host.js"

/** What the look host needs of the person-doc client. */
export interface LookPersonDoc {
  set(values: readonly PersonDocValue[] | ((document: ResolvedPersonDoc) => readonly PersonDocValue[])): Promise<void>
  write(writes: readonly PersonDocWrite[] | ((document: ResolvedPersonDoc, context: PersonDocWriteContext) => readonly PersonDocWrite[])): Promise<void>
  layout(change: PersonLayoutChange): Promise<void>
  deviceOnly(path: string, on: boolean): Promise<void>
  resetLook(values: (document: ResolvedPersonDoc) => readonly PersonDocValue[]): Promise<void>
  readonly initialSync?: Promise<void>
  assetBlob?(reference: PersonLookBackground): Promise<Blob | null>
}

/** Starts the person-doc client; `show` gets the look of every merged document, `preview` an agent's preview over it until it ends (null). */
export type StartLookPersonDoc = (show: (look: PersonLook, noLook?: boolean) => void, preview: (look: PersonLook | null) => void) => Promise<LookPersonDoc>

const report = (message: string, error?: unknown) => { console.debug(`[chariox:look] ${message}`, error ?? "") }

/**
 * Reset look: the built-in default becomes active and its overrides are cleared; the person's own themes stay.
 * The person-doc client also clears this device's device-only layer.
 */
export const resetLookValues = (themeId: string) => (document: ResolvedPersonDoc): readonly PersonDocValue[] => [
  { path: "appearance.active", value: themeId },
  ...Object.keys(document.appearance.overrides[themeId] ?? {}).map(token => ({ path: `appearance.overrides.${themeId}.${token}`, value: null })),
]

type LookStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">

/** `localStorage`: where the look copy and the Reset look note are kept; the page's own, which the boot script reads. */
export function browserLook(
  window: Window,
  start: StartLookPersonDoc,
  localStorage: () => LookStorage = () => window.localStorage,
  confirmedLook?: PersonLook,
  principal?: string,
): LookHost {
  const stored = (name: string): string | null => { try { return localStorage().getItem(name) } catch { return null } }
  const removeStored = (name: string) => { try { localStorage().removeItem(name) } catch { /* ignore unavailable storage */ } }
  const parseStored = (): PersonLook | undefined => {
    const text = stored(lookStorageName)
    if (text === null) return undefined
    const parsed = lookStorageKey.parse(text)
    if (parsed === undefined) {
      removeStored(lookStorageName)
      removeStored(lookOwnerStorageName)
      return undefined
    }
    if (principal !== undefined) {
      const owner = stored(lookOwnerStorageName)
      if (owner !== principal) {
        removeStored(lookStorageName)
        removeStored(lookOwnerStorageName)
        return undefined
      }
    }
    return parsed
  }
  const read = (): PersonLook => parseStored() ?? defaultLook()
  const initialStored = parseStored()
  const known = initialStored !== undefined || confirmedLook !== undefined
  let current = initialStored ?? confirmedLook ?? defaultLook()
  let baseLook = current
  let currentText = lookStorageKey.serialize(current)
  const listeners = new Set<(look: PersonLook) => void>()
  const tell = (look: PersonLook, text = lookStorageKey.serialize(look)) => {
    if (text === currentText) return
    current = look
    currentText = text
    for (const listener of [...listeners]) {
      try { listener(look) } catch (error) { report("look listener failed", error) }
    }
  }
  const keep = (text: string) => {
    try {
      localStorage().setItem(lookStorageName, text)
      if (principal !== undefined) localStorage().setItem(lookOwnerStorageName, principal)
    } catch (error) { report("look cache save failed", error) }
  }
  // A look the kernel confirmed before this browser kept one is the person's: it is kept at once, and stands until the document holds
  // something about the look.
  let confirmed = initialStored === undefined && confirmedLook !== undefined
  if (confirmed) keep(currentText)
  const show = (look: PersonLook) => {
    confirmed = false
    baseLook = look
    const text = lookStorageKey.serialize(look)
    keep(text)
    tell(look, text)
  }
  /** While Reset look's entries are being written, an older document's look must not paint over the default. */
  let resetting: string | null = null
  let resetSeq = 0
  // A preview is painted, never kept for the first paint; when it ends the kept look comes back.
  const personDoc = start((look, noLook) => { if (!(confirmed && noLook) && (resetting === null || look.theme === resetting)) show(look) }, look => tell(look ?? baseLook))
  personDoc.catch(error => report("person doc start failed", error))

  const reset = (themeId: string) => {
    if (!themes.some(theme => theme.id === themeId)) return
    const seq = ++resetSeq
    resetting = themeId
    show(builtInLook(themeId))
    void personDoc.then(doc => doc.resetLook(resetLookValues(themeId))).then(
      () => { try { localStorage().removeItem(lookResetStorageName) } catch { /* the next page writes the same entries again: harmless */ } },
      error => report("reset look write failed", error),
    ).finally(() => { if (resetSeq === seq) resetting = null })
  }
  window.addEventListener(resetLookEvent, event => reset(String((event as CustomEvent<unknown>).detail)))
  // Another tab (a pop-out included) rewrote or cleared the copy: the merged document changed there first.
  window.addEventListener("storage", event => {
    if (event.key === lookStorageName || event.key === null) {
      if (principal !== undefined) {
        const owner = stored(lookOwnerStorageName)
        if (owner !== null && owner !== principal) return
      }
      const next = read()
      baseLook = next
      tell(next)
    }
  })
  // Reset look pressed while the page was starting, before anyone listened.
  const pending = stored(lookResetStorageName)
  if (pending !== null) reset(pending)

  const initialReady: Promise<void> = known ? Promise.resolve() : personDoc.then(doc => doc.initialSync, () => undefined)
  const backgroundBlob = (reference: PersonLookBackground): Promise<Blob | null> =>
    personDoc.then(doc => (doc.assetBlob ? doc.assetBlob(reference) : null), () => null)

  return {
    current: () => current,
    subscribe(listener) { listeners.add(listener); return () => { listeners.delete(listener) } },
    changeLayout(change) {
      personDoc.then(doc => doc.layout(change)).catch(error => report("layout write failed", error))
    },
    reset,
    document: () => personDoc,
    known,
    settled: () => initialReady,
    backgroundBlob,
  }
}

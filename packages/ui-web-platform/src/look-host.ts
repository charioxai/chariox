// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's look as the shell receives it from its composition root: what to paint now, every later change (a choice in Settings, the
// merged person document after another device, tab or agent changed it, Reset look), and the changes the shell makes itself.
import type { PersonDocValue, PersonDocWrite, PersonDocWriteContext, PersonLayoutChange, ResolvedPersonDoc } from "@chariox/terminal-domain"
import type { PersonLook, PersonLookBackground } from "@chariox/terminal-os-model"

export interface LookHost {
  /** The look to paint now, read synchronously from the copy kept for the first paint. */
  current(): PersonLook
  subscribe(listener: (look: PersonLook) => void): () => void
  /** The dock's and the agents panel's choices: written to the person document's layout section (the shell reads it through the data layer). */
  changeLayout(change: PersonLayoutChange): void
  /** Reset look (Settings > Appearance > Reset, or its keys): the built-in theme becomes active without overrides. */
  reset(themeId: string): void
  /** The person-doc client once it has loaded: Settings > Appearance's writes (the theme, overrides, imported themes, device-only marks, Undo). */
  document(): Promise<LookDocument>
  /** True synchronously when the browser already had a saved look copy (second load), false on a fresh browser awaiting first sync. */
  readonly known?: boolean
  /** Resolves once the person's initial look is known (immediately on second load, or after the first person-doc sync attempt on first load). */
  settled?(): Promise<void>
  /** Reads a person-asset background file from this browser or a linked kernel; null when unavailable. */
  backgroundBlob?(reference: PersonLookBackground): Promise<Blob | null>
}

/** What Settings > Appearance writes to the person document; each write shows at once and is kept in this client's copy. */
export interface LookDocument {
  set(values: readonly PersonDocValue[] | ((document: ResolvedPersonDoc) => readonly PersonDocValue[])): Promise<void>
  write(writes: readonly PersonDocWrite[] | ((document: ResolvedPersonDoc, context: PersonDocWriteContext) => readonly PersonDocWrite[])): Promise<void>
  /** Keeps a layout field or the dock (`layout.<kind>.<field>`, `layout.<kind>.dock`) on this client only, or shares it again. */
  deviceOnly(path: string, on: boolean): Promise<void>
}

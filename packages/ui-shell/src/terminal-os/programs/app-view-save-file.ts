// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A file the person saves from a Chariox-signed App goes where files saved from the Files program go. The App names it
// while the person's click still counts and gets a number back; the content follows in pieces, however long it takes.
import { coded } from "../../user-app-views/native-app-view.js"

const maxFileBytes = 64 * 1024 * 1024
const maxNameChars = 200

/** The name of one file in one folder: no path, nothing invisible that makes it look like another kind of file. */
export function savedFileName(name: unknown): string | null {
  if (typeof name !== "string") return null
  const plain = name.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, "").replace(/[/\\:*?"<>|]/g, "_").trim().replace(/^\.+/, "")
  if (!plain) return null
  const ending = /\.[^.]{1,16}$/.exec(plain)?.[0] ?? ""
  const start = [...plain.slice(0, plain.length - ending.length)].slice(0, maxNameChars - ending.length).join("")
  return start + ending
}

export function createAppFileSaver(page: Document, save: (blob: Blob, name: string) => void): (input: unknown) => { readonly saveId: number } | { readonly saved: string } | { readonly received: number } {
  let saves = 0
  // One at a time: a new click ends a file that never came to its end.
  let open: { readonly saveId: number; readonly name: string; readonly pieces: Uint8Array<ArrayBuffer>[]; received: number } | null = null
  return input => {
    const asked = input !== null && typeof input === "object" && !Array.isArray(input) ? input as Record<string, unknown> : {}
    if (asked.saveId === undefined) {
      const name = savedFileName(asked.name)
      if (!name) throw coded("INVALID_ARGUMENT", "This file has no name it can be saved under")
      if (!page.defaultView?.navigator.userActivation?.isActive) throw coded("SAVE_NEEDS_CLICK", "A file is saved only when the person clicks it")
      open = { saveId: ++saves, name, pieces: [], received: 0 }
      return { saveId: open.saveId }
    }
    if (!open || asked.saveId !== open.saveId) throw coded("SAVE_ENDED", "This file is no longer being saved")
    if (typeof asked.dataBase64 !== "string") throw coded("INVALID_ARGUMENT", "A piece of the file is missing")
    const piece = Uint8Array.from(atob(asked.dataBase64), char => char.charCodeAt(0))
    open.received += piece.length
    if (open.received > maxFileBytes) {
      open = null
      throw coded("FILE_TOO_LARGE", "This file is too large to save from here")
    }
    open.pieces.push(piece)
    if (asked.final !== true) return { received: open.received }
    const { name, pieces } = open
    open = null
    save(new Blob(pieces, { type: "application/octet-stream" }), name)
    return { saved: name }
  }
}

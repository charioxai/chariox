// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The owner's dedicated answers to an App's requests. `roomId` is empty for one raised while the person has an App open.
type Send = (request: Record<string, unknown>) => Promise<unknown>

const record = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null

const MAX_EXTERNAL_FILE_NAME_UTF8_BYTES = 255

function truncateUtf8Bytes(text: string, maxBytes: number): string {
  let bytes = 0
  let out = ""
  for (const ch of text) {
    const code = ch.codePointAt(0)!
    const step = code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code <= 0xffff ? 3 : 4
    if (bytes + step > maxBytes) break
    bytes += step
    out += ch
  }
  return out
}

/** Strips any directory prefix, C0/C1 control characters, and traversal segments, capping to the kernel's 255 UTF-8 byte limit. */
export function sanitizeExternalFileName(rawName: string): string | null {
  const normalized = rawName.replaceAll("\\", "/")
  const stripped = normalized.slice(normalized.lastIndexOf("/") + 1).replace(/[\u0000-\u001F\u007F-\u009F]/g, "").trim()
  const base = truncateUtf8Bytes(stripped, MAX_EXTERNAL_FILE_NAME_UTF8_BYTES).trim()
  if (!base || base === "." || base === "..") return null
  return base
}

export async function grantAppFiles(send: Send, roomId: string, operationId: string, files: readonly { readonly name: string; readonly contentsBase64: string }[]): Promise<void> {
  const safeFiles = files.map(file => {
    const name = sanitizeExternalFileName(file.name)
    if (!name) throw new Error("One of the selected files has an invalid name.")
    return { name, contents_base64: file.contentsBase64 }
  })
  const reply = record(await send({ GrantAppFile: { session_id: roomId, operation_id: operationId, files: safeFiles } }))
  if (record(reply?.AppFileGranted)?.operation_id !== operationId) throw new Error("The machine did not take the files. Choose them again.")
}

/** Why the machine did not take a folder: it tells only the kind of refusal. A path that leads nowhere is "not found". */
const NO_SUCH_FOLDER = "There is no such folder on that machine. Enter its full path, for example ~/Music."
const FOLDER_REFUSALS: Readonly<Record<string, string>> = {
  invalid_request: NO_SUCH_FOLDER,
  not_found: NO_SUCH_FOLDER,
  conflict: "The App no longer asks for this folder.",
  limit_exceeded: "This App already has as many folders as it may have.",
}

/** The folder the person named for an App. */
export async function grantAppFolder(send: Send, folder: { readonly operationId: string; readonly installationId: string; readonly mode: "read_only" | "read_write" }, path: string): Promise<void> {
  const reply = record(await send({ GrantAppFolder: { installation_id: folder.installationId, operation_id: folder.operationId, path: path.trim(), mode: folder.mode } }))
  if (record(reply?.AppFolderGranted)?.operation_id === folder.operationId) return
  throw new Error(FOLDER_REFUSALS[String(record(reply?.AppRequestFailed)?.code)] ?? "The machine could not open this folder. Try again, or choose another one.")
}

export async function takeAppHostAction(send: Send, roomId: string, operationId: string): Promise<{ readonly kind: "clipboard_write"; readonly text: string } | { readonly kind: "open_link"; readonly url: string }> {
  const accepted = record(record(await send({ AcceptAppHostAction: { session_id: roomId, operation_id: operationId } }))?.AppHostActionAccepted)
  const action = record(accepted?.action)
  if (accepted?.operation_id !== operationId || !action) throw new Error("The machine did not take the offer. It may have expired.")
  if (action.kind === "clipboard_write" && typeof action.text === "string") return { kind: "clipboard_write", text: action.text }
  if (action.kind === "open_link" && typeof action.url === "string") return { kind: "open_link", url: action.url }
  throw new Error("The machine offered an action this client does not know.")
}

export async function takeAppFile(send: Send, roomId: string, operationId: string): Promise<{ readonly name: string; readonly contentsBase64: string }> {
  const file = record(record(await send({ SaveAppFileExport: { session_id: roomId, operation_id: operationId } }))?.AppFileExport)
  if (file?.operation_id !== operationId || typeof file.name !== "string" || typeof file.contents_base64 !== "string") throw new Error("The machine did not give the file. It may have expired.")
  return { name: file.name, contentsBase64: file.contents_base64 }
}

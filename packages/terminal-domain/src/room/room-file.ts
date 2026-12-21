// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "../platform/kernel-link.js"
import { record, text, type RoomAgent } from "./room-state.js"

export type RoomImage = { readonly path: string; readonly mime: string; readonly bytes: Uint8Array<ArrayBuffer> }
/** An HTML page the agent wrote to be shown in its reply (a chart, a diagram): the pane draws it in a sandboxed frame. */
export type RoomVisual = { readonly path: string; readonly html: string }

// The kernel caps a whole-file read; an image is shown only when it arrives complete.
const maxImageBytes = 1_000_000
// The kernel's ReadKernelFile moves at most this much per request.
const kernelChunkBytes = 256 * 1024

export async function readRoomImage(link: KernelLink, agent: RoomAgent | undefined, reference: string): Promise<RoomImage> {
  const { path, bytes } = outsideWorkspace(agent, reference) ? { path: reference, bytes: await readKernelBytes(link, reference) } : await readWorkspaceBytes(link, agent, reference)
  const mime = imageMime(bytes)
  if (!mime) throw new Error("This file is not a PNG, JPEG, GIF, WebP or SVG image. Open it in its application.")
  return { path, mime, bytes }
}

// A page is read like a picture: whole, from the worktree or with the kernel's own file read, and never larger than one.
export async function readRoomVisual(link: KernelLink, agent: RoomAgent | undefined, reference: string): Promise<RoomVisual> {
  const { path, bytes } = outsideWorkspace(agent, reference) ? { path: reference, bytes: await readKernelBytes(link, reference) } : await readWorkspaceBytes(link, agent, reference)
  return { path, html: new TextDecoder().decode(bytes) }
}

async function readWorkspaceBytes(link: KernelLink, agent: RoomAgent | undefined, reference: string) {
  const { path, content } = await readWorkspaceFile(link, agent, reference, maxImageBytes)
  if (content?.truncated === true || Number(content?.size_bytes) > maxImageBytes) throw new RoomFileTooLarge()
  const bytes = typeof content?.content_base64 === "string" ? decode(content.content_base64) : typeof content?.content_text === "string" ? new TextEncoder().encode(content.content_text) : new Uint8Array()
  return { path: text(content?.path) || path, bytes }
}

const tooLarge = "This file is larger than 1 MB. Open it in its application."
/** A file over the 1 MB a Room view reads: a view says so in its own words, and does not read it again. */
export class RoomFileTooLarge extends Error {
  constructor() { super(tooLarge) }
}
const decode = (base64: string) => Uint8Array.from(atob(base64), character => character.charCodeAt(0))

// Agents often draw a chart into a temp directory rather than their worktree. A full path outside the worktree is read with the kernel's own file read, which refuses anyone it would refuse elsewhere.
function outsideWorkspace(agent: RoomAgent | undefined, reference: string): boolean {
  const root = agent?.workspace?.worktree.replace(/\/+$/, "")
  return reference.startsWith("/") && !(root && reference.startsWith(`${root}/`)) && !reference.split("/").some(part => part === "." || part === "..") && !/[\x00-\x1f\x7f\\]/.test(reference)
}

async function readKernelBytes(link: KernelLink, path: string): Promise<Uint8Array<ArrayBuffer>> {
  const parts: Uint8Array[] = []
  let offset = 0
  for (;;) {
    const chunk = record(record(await link.send({ ReadKernelFile: { path, offset, length: kernelChunkBytes } }))?.KernelFileChunk)
    if (!chunk || typeof chunk.data_base64 !== "string") throw new Error("The machine did not return this file. Open it in its application.")
    if (Number(chunk.size) > maxImageBytes) throw new RoomFileTooLarge()
    const bytes = decode(chunk.data_base64)
    parts.push(bytes)
    offset += bytes.length
    if (chunk.eof === true || bytes.length === 0 || offset >= Number(chunk.size)) break
  }
  const bytes = new Uint8Array(offset)
  parts.reduce((at, part) => { bytes.set(part, at); return at + part.length }, 0)
  return bytes
}

async function readWorkspaceFile(link: KernelLink, agent: RoomAgent | undefined, target: string, maxBytes: number) {
  const workspace = agent?.workspace
  if (!workspace) throw new Error("The machine has not supplied this agent's workspace. Reconnect this Room before opening files.")
  const root = workspace.worktree.replace(/\/+$/, "")
  const path = target.startsWith(`${root}/`) ? target.slice(root.length + 1) : target
  if (!path || path.startsWith("/") || /[\x00-\x1f\x7f\\]/.test(path) || path.split("/").some(part => !part || part === "." || part === "..")) throw new Error("This file is outside the agent's workspace or has an unsupported path.")
  const response = await link.send({ GetWorkspaceFileContent: { workspace_id: workspace.id, worktree_id: workspace.worktree, path, compare_ref: null, known_fingerprint: null, max_bytes: maxBytes } })
  return { path, content: record(record(record(response)?.WorkspaceFileContent)?.content) }
}

function imageMime(bytes: Uint8Array): string | null {
  const ascii = (from: number, to: number) => String.fromCharCode(...bytes.subarray(from, to))
  if (bytes[0] === 0x89 && ascii(1, 8) === "PNG\r\n\x1a\n") return "image/png"
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg"
  if (ascii(0, 4) === "GIF8") return "image/gif"
  if (ascii(0, 4) === "RIFF" && ascii(8, 12) === "WEBP") return "image/webp"
  // Shown only through an <img>, where an SVG cannot run scripts or load anything.
  if (/^\s*(?:<\?xml[^>]*>\s*)?(?:<!--[\s\S]*?-->\s*)*(?:<!DOCTYPE[^>]*>\s*)?<svg[\s>]/i.test(new TextDecoder().decode(bytes.subarray(0, 2048)))) return "image/svg+xml"
  return null
}

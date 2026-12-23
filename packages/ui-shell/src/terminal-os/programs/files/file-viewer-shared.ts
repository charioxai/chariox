// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the file viewer's parts share: the limits the kernel-facing reads keep to, the state a part reports, and the words for sizes.
import { useEffect } from "react"
import { plainKernelFailure, type FileFormat, type OpenedFile } from "@chariox/terminal-domain"
import type { MediaFormat } from "./file-viewer-media.js"

/** A text or Markdown file up to this size is read as one page; a larger one is paged and never read whole. */
export const wholeTextBytes = 1024 * 1024
export const textPageBytes = 128 * 1024
/** Images and PDFs are previewed only up to these sizes; a larger file shows as a card with Download. */
export const imageCapBytes = 25 * 1024 * 1024
export const pdfCapBytes = 50 * 1024 * 1024

export type ViewState = "loading" | "ready" | "error"

/** The part that reads the file tells the viewer's root how it is doing, for `data-files-state`. */
export function useReportState(report: (state: ViewState) => void, state: ViewState): void {
  useEffect(() => report(state), [report, state])
}

export const messageOf = (error: unknown): string => plainKernelFailure(error instanceof Error ? error.message : String(error))
export const nameOf = (path: string): string => {
  const trimmed = path.replace(/\/+$/, "")
  return trimmed ? trimmed.slice(trimmed.lastIndexOf("/") + 1) : "/"
}

export const typeLabel = (format: MediaFormat): string => {
  if (format.kind === "pdf") return "PDF document"
  const baseMime = format.mime.split(";", 1)[0]?.trim() ?? ""
  const slash = baseMime.indexOf("/")
  const subtype = (slash >= 0 ? baseMime.slice(slash + 1) : baseMime).split("+", 1)[0]?.trim() ?? ""
  return subtype ? `${subtype.toUpperCase()} image` : "Image"
}

/** A browser without its own PDF viewer, Android Chrome among them, would draw only its placeholder in a frame. */
const browserDrawsPdf = (): boolean => (globalThis.navigator as { readonly pdfViewerEnabled?: boolean } | undefined)?.pdfViewerEnabled !== false

/** What is shown: a file too large for its preview, or a PDF the browser cannot draw, is a card, and a Markdown file too large
 * to draw is text. */
export function previewFormat({ info, format }: OpenedFile): FileFormat {
  if (format.kind === "markdown" && info.size > wholeTextBytes) return { kind: "text", language: "markdown" }
  if ((format.kind === "image" && info.size > imageCapBytes) || (format.kind === "pdf" && (info.size > pdfCapBytes || !browserDrawsPdf()))) return { kind: "binary", type: typeLabel(format) }
  return format
}

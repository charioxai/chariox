// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What drawing markdown needs beyond the shell: markdown-it and DOMPurify (about 130 KB), loaded with the first markdown a
// page draws (terminal-os/markdown-library-chunk.ts), never with the shell itself.
import MarkdownIt from "markdown-it"
import { markdownMath } from "./markdown-math.js"

/** The parser a pane draws markdown with. */
export const paneMarkdown = new MarkdownIt({ html: false, linkify: true, breaks: true })
paneMarkdown.linkify.set({ fuzzyLink: false, fuzzyEmail: false })
// $…$, $$…$$, \(…\) and \[…\] are math: KaTeX draws them once its lazy chunk loads; the source shows until then.
paneMarkdown.use(markdownMath)
// markdown-it's own rule, plus SVG data URLs: an SVG is drawn only through an <img>, where it cannot run scripts.
paneMarkdown.validateLink = url => !/^(?:vbscript|javascript|file|data):/i.test(url.trim()) || /^data:image\/(?:gif|png|jpe?g|webp|svg\+xml)[;,]/i.test(url.trim())
// An agent names a file on its machine by its file: address ("[CELLS.md](file:///root/work/CELLS.md)"). The pane takes it as the
// decoded path it names, a file like any other it names, since a target without a scheme is read as a path, never as an address.
// One that names no absolute path here (another host, a relative path, a broken escape) stays refused.
const normalizeLink = paneMarkdown.normalizeLink.bind(paneMarkdown)
paneMarkdown.normalizeLink = url => fileUrlPath(url) ?? normalizeLink(url)

function fileUrlPath(address: string): string | null {
  const named = /^file:\/\/(?:localhost)?(\/[^?#]*)/i.exec(address)?.[1]
  if (!named) return null
  try { return decodeURIComponent(named) } catch { return null }
}

export { renderTranscriptHtml } from "../transcript-renderer.js"

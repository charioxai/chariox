// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A line of only markers can still become a list item, a rule, a heading or its underline, a quote, a fence or a drawing:
// -, =, *, 1., >, #, a list item with no text yet ("- ", "- *"), or a fence or <svg being typed.
const unfinished = /^(?=\s*\S)\s*(?:(?:[-*+>]|\d+[.)])\s+)*(?:[-=*_+]{1,3}|\d+[.)]?|>|#{1,6}|`{1,2}|~{1,2}|<(?:s(?:vg?)?)?)?\s*$/

const fenceMarkerLine = /^\s*(?:(?:[-*+>]|\d+[.)])\s+)*(?:(`{3,})|(~{3,}))/

function isFenceMarkerLine(line: string): boolean {
  const m = fenceMarkerLine.exec(line)
  if (!m) return false
  return m[1] ? !line.slice(m[0].length).includes("`") : true
}

/**
 * The text of a reply that is still streaming, made safe to render: the unfinished end never shows markdown syntax
 * and never takes a shape it will lose a moment later (a lone "-" making the line above a heading, a half link, an open code span).
 */
export function settleStreamingMarkdown(text: string): string {
  const lines = text.split("\n")
  if (lines.length > 1 && unfinished.test(lines.at(-1)!)) lines.pop()
  // A table is a paragraph until its delimiter row is complete; its first lines wait until then.
  const end = lines.at(-1) === "" ? lines.length - 1 : lines.length
  let start = end
  while (start > 0 && /^\s*\|/.test(lines[start - 1]!)) start--
  const complete = end - start - (end === lines.length ? 1 : 0)
  if (end > start && complete < 2) lines.splice(start)
  const fences = lines.filter(isFenceMarkerLine).length
  // Inside an unclosed fence the code block already renders as code; a closing marker still being typed is not a code line,
  // and a fence that opens on the last line waits for its line to end, since its language may still be arriving.
  if (fences % 2 === 1) return (/^\s*(?:`{1,2}|~{1,2}|```.*|~~~.*)$/.test(lines.at(-1) ?? "") ? lines.slice(0, -1) : lines).join("\n")
  let last = lines.pop() ?? ""
  // A fence marker line opens or closes its block as it is.
  if (isFenceMarkerLine(last)) return [...lines, last].join("\n")
  // An image whose target is still arriving is held back whole: it becomes a picture, never its "!" and alt text.
  // A link whose target is still arriving shows as its text; a bracket not yet closed is held back.
  last = last.replace(/!\[[^\]\n]*\]\([^)\n]*$/, "").replace(/\[([^\]\n]*)\]\([^)\n]*$/, "$1").replace(/!?\[[^\]\n]*$/, "")
  const ticks = (last.match(/`/g) ?? []).length
  if (ticks % 2 === 1) last = /`\s*$/.test(last) ? last.replace(/`\s*$/, "") : `${last}\``
  const strong = (last.match(/\*\*/g) ?? []).length
  // Closed right after its last word: "**Main **" would not be bold, and the word would lose it as the next one arrives.
  if (strong % 2 === 1) last = /\*\*\s*$/.test(last) ? last.replace(/\*\*\s*$/, "") : `${last.trimEnd()}**`
  // What is left may be only a marker again ("- **" is "- ", "  - `" would make the line above a heading).
  return [...lines, ...unfinished.test(last) ? [] : [last]].join("\n")
}

const topFenceLine = /^\s{0,3}(`{3,}|~{3,})/
const indentedFenceLine = /^\s*(`{3,}|~{3,})/
const topMarkerFenceLine = /^\s{0,3}(?:(?:[-*+>]|\d+[.)])\s+)+(`{3,}|~{3,})/
const nestedMarkerFenceLine = /^\s*(?:(?:[-*+>]|\d+[.)])\s+)+(`{3,}|~{3,})/
const topMathFenceLine = /^\s{0,3}\$\$\s*$/
const indentedMathFenceLine = /^\s*\$\$\s*$/
const topSvgOpenLine = /^\s{0,3}<svg[\s>]/
const indentedSvgOpenLine = /^\s*<svg[\s>]/
const closingFenceLine = /^\s*(?:>\s*)*(`{3,}|~{3,})\s*$/
const refDefLine = /^\s{0,3}\[[^\]]+\]:/m
// Matches a list/quote start or an unfinished marker being typed char-by-char (e.g. "-", "*", "+", ">", "2", "2.").
const listOrQuoteStart = /^\s{0,3}(?:[-*+>]|\d+[.)]?)(?:\s|$)/
const alwaysContinueLine = /^(?:[ \t]+|\s*\||\s*[-=]+\s*$)/

function validFenceOpening(line: string, match: RegExpExecArray): { readonly char: string; readonly len: number } | null {
  const marker = match[1]!
  const char = marker[0]!
  // CommonMark §4.5: backtick fence info strings cannot contain backticks (e.g. "```foo``` inline code" is a paragraph).
  if (char === "`" && line.slice(match[0].length).includes("`")) return null
  return { char, len: marker.length }
}

/** True when `text` contains a Markdown link reference definition (`[id]: url`) that can affect earlier blocks. */
export function hasMarkdownRefDef(text: string): boolean {
  return refDefLine.test(text)
}

/**
 * Finds the latest character offset in `text` ending right after a blank line (`\n\n`) where every block before the
 * offset is structurally complete and independent of what streams after it (not inside a code fence, `$$` math block,
 * raw `<svg>`, or continued by an indented/loose-list/table/setext line). Returns 0 when no safe split exists.
 */
export function findStableMarkdownSplit(text: string): number {
  if (!text.includes("\n\n")) return 0
  const lines = text.split("\n")
  let inFence: { readonly char: string; readonly len: number; readonly inList: boolean } | null = null
  let inMath = false
  let inSvg = false
  let inListOrQuote = false
  let offset = 0
  let bestSplit = 0
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!
    const nextOffset = offset + line.length + (i < lines.length - 1 ? 1 : 0)
    const indented = /^[ \t]/.test(line)
    if (inFence) {
      const m = inFence.inList ? closingFenceLine.exec(line) : topFenceLine.exec(line)
      if (m && m[1]![0] === inFence.char && m[1]!.length >= inFence.len && (inFence.inList || /^\s*$/.test(line.slice(m[0].length)))) {
        inFence = null
      }
      offset = nextOffset
      continue
    }
    const mfm = (inListOrQuote ? nestedMarkerFenceLine : topMarkerFenceLine).exec(line)
    const markerFence = mfm ? validFenceOpening(line, mfm) : null
    if (markerFence) {
      inListOrQuote = true
      inFence = { ...markerFence, inList: true }
      offset = nextOffset
      continue
    }
    const fm = (inListOrQuote ? indentedFenceLine : topFenceLine).exec(line)
    const fence = fm ? validFenceOpening(line, fm) : null
    if (fence) {
      if (!indented) inListOrQuote = false
      inFence = { ...fence, inList: inListOrQuote }
      offset = nextOffset
      continue
    }
    if ((inListOrQuote ? indentedMathFenceLine : topMathFenceLine).test(line)) {
      inMath = !inMath
      if (!indented) inListOrQuote = false
      offset = nextOffset
      continue
    }
    if (!inSvg && (inListOrQuote ? indentedSvgOpenLine : topSvgOpenLine).test(line) && !/<\/svg>\s*$/.test(line)) {
      inSvg = true
      if (!indented) inListOrQuote = false
      offset = nextOffset
      continue
    }
    if (inSvg) {
      if (/<\/svg>\s*$/.test(line)) inSvg = false
      offset = nextOffset
      continue
    }
    if (!inMath && line === "" && i > 0 && i < lines.length - 1) {
      const nextLine = lines[i + 1]!
      const continuesList = inListOrQuote && listOrQuoteStart.test(nextLine)
      if (nextLine !== "" && !alwaysContinueLine.test(nextLine) && !continuesList) {
        bestSplit = nextOffset
      }
    } else if (line !== "") {
      if (listOrQuoteStart.test(line)) {
        inListOrQuote = true
      } else if (!indented) {
        inListOrQuote = false
      }
    }
    offset = nextOffset
  }
  return bestSplit
}

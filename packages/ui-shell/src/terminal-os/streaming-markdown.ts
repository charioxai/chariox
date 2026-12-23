// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A line of only markers can still become a list item, a rule, a heading or its underline, a quote, a fence or a drawing:
// -, =, *, 1., >, #, a list item with no text yet ("- ", "- *"), or a fence or <svg being typed.
const unfinished = /^(?=\s*\S)\s*(?:(?:[-*+>]|\d+[.)])\s+)*(?:[-=*_+]{1,3}|\d+[.)]?|>|#{1,6}|`{1,2}|~{1,2}|<(?:s(?:vg?)?)?)?\s*$/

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
  const fences = lines.filter(line => /^\s*(?:```|~~~)/.test(line)).length
  // Inside an unclosed fence the code block already renders as code; a closing marker still being typed is not a code line,
  // and a fence that opens on the last line waits for its line to end, since its language may still be arriving.
  if (fences % 2 === 1) return (/^\s*(?:`{1,2}|~{1,2}|```.*|~~~.*)$/.test(lines.at(-1) ?? "") ? lines.slice(0, -1) : lines).join("\n")
  let last = lines.pop() ?? ""
  // A fence marker line opens or closes its block as it is.
  if (/^\s*(?:```|~~~)/.test(last)) return [...lines, last].join("\n")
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

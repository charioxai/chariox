// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// What a provider writes around a command it asks for. The card shows the command in its own block, so a line that only says the same again
// stays away; a line that says anything more is kept.

const oneLine = (text: string) => text.replace(/\s+/g, " ").trim()

/** Whether `piece` stands in the command as whole words. A pattern of signs alone (`*`) can mean more than the command, so it never counts. */
function standsIn(command: string, piece: string): boolean {
  if (!/[\p{L}\p{N}]/u.test(piece)) return false
  for (let at = command.indexOf(piece); at >= 0; at = command.indexOf(piece, at + 1)) {
    if (!/[^\s;&|(){}`'"=]$/.test(command.slice(0, at)) && !/^[^\s;&|(){}`'"<>]/.test(command.slice(at + piece.length))) return true
  }
  return false
}

/** Whether every pattern of the list is a part of the command. The list is joined with ", ", which a pattern may hold itself. */
function patternsSayTheSame(command: string, list: string): boolean {
  const parts = oneLine(list).split(", ")
  if (parts.length > 100) return false
  const reached = new Set([0])
  for (let from = 0; from < parts.length; from++) {
    if (!reached.has(from)) continue
    for (let to = from + 1; to <= parts.length; to++) if (standsIn(command, parts.slice(from, to).join(", "))) reached.add(to)
  }
  return reached.has(parts.length)
}

/** The provider's other lines without the question, the tool's name and the patterns that the card already shows. */
export function withoutRepeats(command: string, extra: string): string | null {
  let text = extra
  const patterns = /(?:^|\n)patterns:([\s\S]*)$/i.exec(text)
  if (patterns && patternsSayTheSame(oneLine(command), patterns[1]!)) text = text.slice(0, patterns.index)
  // The card's title already says that Claude wants to run a command; Bash is how it runs every one.
  text = text.replace(/^Claude Code wants to run Bash\.[ \t]*(?:\n|$)/, "")
  const question = /^Approve OpenCode (.+) request\?[ \t]*(?:\n|$)/i.exec(text)
  if (question) {
    const name = question[1]!.toLowerCase(), rest = text.slice(question[0].length)
    text = rest.replace(/^\s*tool:[ \t]*([^\n]*)(?:\n|$)/i, (line, tool: string) => tool.trim().toLowerCase() === name ? "" : line)
  }
  return text.trim() || null
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type JsoncParseResult =
  | { readonly ok: true; readonly value: unknown; readonly json: string }
  | { readonly ok: false; readonly message: string }

export function parseWorkflowSchemaJsonc(source: string): JsoncParseResult {
  const json = stripJsoncCommentsAndTrailingCommas(source)
  try {
    return { ok: true, value: JSON.parse(json) as unknown, json }
  } catch (error) {
    return {
      ok: false,
      message: error instanceof Error ? error.message : "schema is not valid JSON",
    }
  }
}

export function stripJsoncCommentsAndTrailingCommas(source: string): string {
  const withoutComments = stripJsoncComments(source)
  return stripTrailingCommas(withoutComments)
}

function stripJsoncComments(source: string): string {
  let output = ""
  let inString = false
  let escaped = false
  for (let index = 0; index < source.length; index += 1) {
    const char = source[index] ?? ""
    const next = source[index + 1] ?? ""
    if (inString) {
      output += char
      if (escaped) {
        escaped = false
      } else if (char === "\\") {
        escaped = true
      } else if (char === "\"") {
        inString = false
      }
      continue
    }
    if (char === "\"") {
      inString = true
      output += char
      continue
    }
    if (char === "/" && next === "/") {
      while (index < source.length && source[index] !== "\n") {
        index += 1
      }
      output += "\n"
      continue
    }
    if (char === "/" && next === "*") {
      index += 2
      while (index < source.length && !(source[index] === "*" && source[index + 1] === "/")) {
        output += source[index] === "\n" ? "\n" : " "
        index += 1
      }
      index += 1
      continue
    }
    output += char
  }
  return output
}

function stripTrailingCommas(source: string): string {
  let output = ""
  let inString = false
  let escaped = false
  for (let index = 0; index < source.length; index += 1) {
    const char = source[index] ?? ""
    if (inString) {
      output += char
      if (escaped) {
        escaped = false
      } else if (char === "\\") {
        escaped = true
      } else if (char === "\"") {
        inString = false
      }
      continue
    }
    if (char === "\"") {
      inString = true
      output += char
      continue
    }
    if (char === ",") {
      let lookahead = index + 1
      while (/\s/.test(source[lookahead] ?? "")) {
        lookahead += 1
      }
      const next = source[lookahead]
      if (next === "}" || next === "]") {
        continue
      }
    }
    output += char
  }
  return output
}

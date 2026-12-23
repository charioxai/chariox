// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A step's own words ("Check the deploy", "Checking the docs", "Ran npm test") in the tense its group's line needs, read from the
// first word alone: no model is asked. Words that do not start with a verb this knows are left as they were written.

// Irregular verbs: base, -ing form, past.
const irregular: readonly (readonly [string, string, string])[] = [
  ["run", "running", "ran"], ["rerun", "rerunning", "reran"], ["read", "reading", "read"], ["write", "writing", "wrote"],
  ["rewrite", "rewriting", "rewrote"], ["make", "making", "made"], ["take", "taking", "took"], ["get", "getting", "got"],
  ["find", "finding", "found"], ["build", "building", "built"], ["rebuild", "rebuilding", "rebuilt"], ["think", "thinking", "thought"],
  ["see", "seeing", "saw"], ["set", "setting", "set"], ["put", "putting", "put"], ["keep", "keeping", "kept"], ["send", "sending", "sent"],
  ["draw", "drawing", "drew"], ["choose", "choosing", "chose"], ["hold", "holding", "held"], ["bring", "bringing", "brought"],
  ["understand", "understanding", "understood"], ["say", "saying", "said"], ["tell", "telling", "told"], ["do", "doing", "did"],
  ["go", "going", "went"], ["give", "giving", "gave"], ["begin", "beginning", "began"], ["leave", "leaving", "left"],
  ["split", "splitting", "split"], ["cut", "cutting", "cut"], ["shut", "shutting", "shut"], ["lead", "leading", "led"],
]
// The imperatives agents start a call's description with (Claude's Bash description, Codex step titles).
const verbs = new Set(["add", "analyze", "apply", "bump", "call", "capture", "check", "clean", "clear", "clone", "close", "collect", "commit",
  "compare", "compile", "confirm", "copy", "count", "create", "debug", "delete", "deploy", "diff", "download", "edit", "ensure", "explore",
  "extract", "fetch", "fix", "format", "generate", "grep", "inspect", "install", "kill", "launch", "lint", "list", "load", "locate", "look",
  "measure", "merge", "move", "open", "parse", "patch", "ping", "plan", "plot", "print", "probe", "pull", "push", "query", "record",
  "refresh", "reload", "remove", "rename", "render", "replace", "reset", "restart", "resume", "retry", "review", "save", "scan", "search",
  "show", "sort", "start", "stop", "summarize", "sync", "tail", "test", "trace", "trim", "try", "update", "upload", "use", "validate",
  "verify", "view", "wait", "watch"])
// Words ending in -ing or -ed that are not a verb's forms.
const notVerbs = new Set(["something", "nothing", "anything", "everything", "thing", "things", "string", "strings", "morning", "evening",
  "ring", "king", "spring", "ceiling", "during", "pending", "need", "speed", "seed", "feed", "shed", "bed", "red"])
// A short word ending consonant-vowel-consonant doubles its last letter ("stop", "stopping"); these do not.
const undoubled = new Set(["open", "edit", "visit", "limit", "listen", "offer"])

const consonantY = /[^aeiou]y$/
const shortDoubling = (base: string) => base.length <= 4 && /(?:^|[^aeiou])[aeiou][bdgmnprt]$/.test(base) && !undoubled.has(base)

function gerundOf(base: string): string {
  if (base.endsWith("ie")) return `${base.slice(0, -2)}ying`
  if (base.endsWith("e") && !base.endsWith("ee")) return `${base.slice(0, -1)}ing`
  return shortDoubling(base) ? `${base}${base.at(-1)}ing` : `${base}ing`
}

function pastOf(base: string): string {
  if (base.endsWith("e")) return `${base}d`
  if (consonantY.test(base)) return `${base.slice(0, -1)}ied`
  return shortDoubling(base) ? `${base}${base.at(-1)}ed` : `${base}ed`
}

function forms(word: string): { readonly present: string; readonly past: string } | null {
  if (notVerbs.has(word)) return null
  const known = irregular.find(forms => forms.includes(word))
  if (known) return { present: known[1], past: known[2] }
  if (word.length > 5 && word.endsWith("ing")) {
    const stem = word.slice(0, -3)
    return { present: word, past: consonantY.test(stem) ? `${stem.slice(0, -1)}ied` : `${stem}ed` }
  }
  if (word.length > 4 && word.endsWith("ied")) return { present: `${word.slice(0, -3)}ying`, past: word }
  if (word.length > 4 && word.endsWith("ed")) return { present: `${word.slice(0, -2)}ing`, past: word }
  return verbs.has(word) ? { present: gerundOf(word), past: pastOf(word) } : null
}

/** `words` with its first word in the present ("Checking …") or past ("Checked …") tense, when that word is a verb. */
export function stepTense(words: string, tense: "present" | "past"): string {
  const [, first = "", rest = ""] = /^(\S+)([\s\S]*)$/.exec(words) ?? []
  const found = forms(first.toLowerCase())
  if (!found) return words
  const word = found[tense]
  return `${first[0] === first[0]!.toUpperCase() ? word[0]!.toUpperCase() + word.slice(1) : word}${rest}`
}

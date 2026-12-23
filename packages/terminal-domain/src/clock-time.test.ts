// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import test from "node:test"
import { clockTime, clockTimeWithSeconds, dateAndClockTime, dayAndClockTime, exactDateTime } from "./clock-time.js"
import { formatSentAt } from "./transcript/turn-line.js"

const morning = new Date(2026, 11, 23, 8, 41, 7).getTime()
const evening = new Date(2026, 11, 23, 20, 5, 9).getTime()

// The language is fixed when a process starts, so each language is its own process.
const inLanguage = (language: string, expression: string) => execFileSync(process.execPath, ["--input-type=module", "-e", `
  const at = new Date(2026, 11, 23, 8, 41, 7).getTime()
  const c = await import(${JSON.stringify(new URL("./clock-time.js", import.meta.url).href)}), t = await import(${JSON.stringify(new URL("./transcript/turn-line.js", import.meta.url).href)})
  process.stdout.write(String(${expression}))
`], { encoding: "utf8", env: { ...process.env, LC_ALL: language } })

test("every time of day reads 08:41, also where the language would write 8:41 AM", () => {
  assert.equal(clockTime(morning), "08:41")
  assert.equal(clockTime(evening), "20:05")
  assert.equal(clockTime(new Date(2026, 11, 23, 0, 3)), "00:03", "midnight is not 24:03")
  assert.equal(clockTimeWithSeconds(morning), "08:41:07")
  for (const language of ["en_US.UTF-8", "de_DE.UTF-8"]) {
    assert.equal(inLanguage(language, "c.clockTime(at)"), "08:41", language)
    assert.equal(inLanguage(language, "t.formatSentAt(at, at)"), "08:41", language)
  }
})

test("a date keeps the reader's own order and the time beside it stays 08:41", () => {
  assert.equal(inLanguage("en_US.UTF-8", "c.dateAndClockTime(at)"), "Dec 23, 2026, 08:41")
  assert.equal(inLanguage("en_US.UTF-8", "c.dayAndClockTime(at)"), "Dec 23, 08:41")
  assert.equal(inLanguage("en_US.UTF-8", "c.exactDateTime(at)"), "12/23/2026, 08:41:07")
  assert.match(inLanguage("de_DE.UTF-8", "c.dateAndClockTime(at)"), /^23\. Dez\.? 2026, 08:41$/)
  for (const written of [dateAndClockTime(evening), dayAndClockTime(evening), exactDateTime(evening), formatSentAt(evening, evening + 172_800_000)]) assert.match(written, /20:05/)
})

test("a stamp that is no date reads as nothing", () => {
  assert.equal(clockTime(Number.NaN), "")
  assert.equal(exactDateTime(1e16), "")
})

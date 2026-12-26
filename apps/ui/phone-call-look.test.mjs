// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { contactInitials } from "@chariox/terminal-domain/contacts"
import { formatCallDuration, formatDialNumber } from "@chariox/terminal-domain/phone"
import { executablePath, lookPath, phoneCallLook, written } from "./phone-call-look.mjs"

test("row 2352: the phone's own picture of a call has the places, sizes and colours of the call screen", async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  assert.equal(readFileSync(lookPath, "utf8"), written(await phoneCallLook()), "the call screen has changed: run `node apps/ui/phone-call-look.mjs`")
})

test("row 2352: the phone's own picture of a call has the letters of the page", () => {
  // GTK reads no .woff2: `woff2_decompress` makes the .ttf, which keeps the name, and with it the hash, of the page's file.
  const page = readdirSync(join(import.meta.dirname, "../../packages/ui-shell/src/assets/fonts"))
  const names = (files, end) => files.filter(file => file.startsWith("instrument-sans") && file.endsWith(end)).map(file => file.slice(0, -end.length))
  assert.deepEqual(names(readdirSync(join(lookPath, "../fonts")), ".ttf"), names(page, ".woff2"))
})

test("row 2352: the phone's own picture of a call writes numbers, initials and times as the page does", () => {
  const { twoDigitCountryCodes } = JSON.parse(readFileSync(lookPath, "utf8"))
  const numbers = ["+358401234567", "+15550101999", "+15550101", "+4915112345678", "+1", "0401234567", "112", "5550101", "55501", "*100#", " +44 20 7946 0958 ", "+352 621 123 456", ""]
  const names = ["Anna Example", "anna", "Anna von der Example", "(Taxi) 24", "Émile Zola", "🎉 Party", "", "- -"]
  const seconds = [0, 9, 72, 600, 3599, 3600, 36005]
  const own = JSON.parse(execFileSync("python3", ["-c", `
import json, sys
sys.path.insert(0, sys.argv[1])
import kiosk_own_picture as own
numbers, names, seconds, codes = json.loads(sys.argv[2])
print(json.dumps([[own.dial_number(n, codes) for n in numbers], [own.initials(n) for n in names], [own.call_time(5000, 5 + s) for s in seconds]]))
`, join(lookPath, ".."), JSON.stringify([numbers, names, seconds, twoDigitCountryCodes])], { encoding: "utf8", env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" } }))
  assert.deepEqual(own, [numbers.map(formatDialNumber), names.map(name => contactInitials({ name, phones: [], emails: [] })), seconds.map(s => formatCallDuration(5000, 5000 + s * 1000))])
})

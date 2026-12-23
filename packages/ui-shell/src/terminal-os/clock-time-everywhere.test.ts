// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { dateLabel } from "./programs/files/files-format.js"
import { formatLocaleDateTime, formatLocaleShortTime, formatLocaleTime } from "./locale-format.js"
import { localTime } from "./local-time.js"

test("Files, cards and trigger lines write the same time as the clock at the top", () => {
  const at = new Date(2026, 11, 23, 8, 41, 7).getTime()
  assert.equal(localTime(at, new Date(at), true), "08:41")
  assert.equal(formatLocaleShortTime(at), "08:41")
  assert.equal(formatLocaleTime(at), "08:41:07")
  assert.match(formatLocaleDateTime(at), /08:41:07$/)
  assert.match(dateLabel(at), /08:41$/)
})

test("no surface of the interface builds a time of day of its own", () => {
  const root = fileURLToPath(new URL("../../src/", import.meta.url))
  const own = readdirSync(root, { recursive: true, encoding: "utf8" })
    // The wait line names the weekday as well and is written in one language, like the machine's own sentence for it.
    .filter(file => /\.tsx?$/.test(file) && !/\.test\.tsx?$/.test(file) && !file.endsWith("pane-activity.tsx"))
    .filter(file => /timeStyle|\bhour: "|toLocaleTimeString\(|\)\.toLocaleString\(/.test(readFileSync(join(root, file), "utf8")))
  assert.deepEqual(own, [], "use clockTime and its companions from @chariox/terminal-domain")
})

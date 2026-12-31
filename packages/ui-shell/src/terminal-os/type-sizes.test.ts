// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readdir, readFile } from "node:fs/promises"
import test from "node:test"

// TS1 (Miguel 11-22: "only 2 sizes"): the new UI reads at MAIN (--ui-text) and, for sub text, SMALL (--ui-text-small).
// Only the full-screen caller, the lock screen display, the phone's own scale and the agent pane depart from them.
const sources = new URL("../../src/terminal-os/", import.meta.url)
const twoSizeRules = (css: string) => [...css.matchAll(/([^{}]+)\{([^}]*font-size[^}]*)\}/g)].map(match => ({ selector: match[1]!.replace(/\/\*[\s\S]*?\*\//g, "").trim(), size: /font-size: ([^;]+);/.exec(match[2]!)![1]! }))
const agentPane = /^(?:\.terminal-os )?\.(?:shell|terminal-os) (?::is\(\.agent-pane, \.carry-panel(?:, \.center-talk)?\)|\.center-talk) /

async function styleSources() {
  const code = (file: string) => /\.tsx?$/.test(file) && !/\.test\.tsx?$|\.d\.ts$/.test(file)
  const files = (await readdir(sources, { recursive: true })).filter(code)
  return Promise.all(files.map(async file => ({ file, text: await readFile(new URL(file, sources), "utf8") })))
}

test("TS1 only the full-screen caller, lock screen display, phone scale and agent pane declare text sizes", async () => {
  const all = await styleSources()
  const files = all.filter(({ text }) => /font-size\s*:/.test(text)).map(({ file }) => file).sort()
  assert.deepEqual(files, ["lock-screen-styles.ts", "pane-styles.ts", "phone-type-styles.ts", "prototype-styles.ts"], "no other style module adds a size, such as a status bar's 0.87em")
  const shell = twoSizeRules(all.find(({ file }) => file === "prototype-styles.ts")!.text)
  const [main, inherit, small, caller, ...exception] = shell
  assert.deepEqual([main!.size, inherit!.size, small!.size], ["var(--ui-text)", "inherit !important", "var(--ui-text-small) !important"])
  assert.deepEqual(caller, { selector: ":is(.shell, dialog.call-layer) .incoming-call-screen-caller", size: "clamp(var(--display-sm), calc(var(--ui-text) * var(--caller-scale)), var(--display-lg)) !important" })
  assert.deepEqual(exception.map(({ selector }) => agentPane.test(selector)), [true, true, true, true, true], "only the agent pane's 5 rules follow: no 0.9em clock or avatar size")
  for (const { size } of exception) assert.match(size, /^var\(--ap-(?:text|small|meta|code-size)\) !important$/)
  assert.deepEqual(all.filter(({ text }) => /fontSize\s*:\s*["'\d]/.test(text)).map(({ file }) => file), [], "no inline font size")
})

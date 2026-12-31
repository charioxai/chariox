// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Regression guard for Step 2 first-load budget splits: cold shell modules must keep deferred
// action/dialog/audio/skill/popout runtimes behind dynamic import() rather than static imports.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import path from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const srcDir = here.replace(/\/dist(\/|$)/, "/src$1")
const readSource = (rel: string) => readFileSync(path.join(srcDir, rel), "utf8")

function staticImportSpecifiers(source: string): readonly string[] {
  const specs: string[] = []
  const re = /^\s*(?:import|export)\s+(?!type\b)[\s\S]*?\sfrom\s+["']([^"']+)["']/gm
  let match: RegExpExecArray | null
  while ((match = re.exec(source)) !== null) {
    specs.push(match[1]!)
  }
  return specs
}

test("cold shell entry modules do not statically import deferred action, popout, overlay, audio, skill, or attachment chunks", () => {
  const forbidden: readonly [string, readonly string[]][] = [
    ["index.tsx", ["./use-window-popouts.js", "./popout-queue.js", "./overlay.js", "./phone-bar.js", "./phone-prompt-layout.js"]],
    ["prompt-bar.tsx", [
      // ./prompt-attachments.js, ./prompt-attachment-actions.js, and ./prompt-new-room-actions.js stay static
      // (as on main) so sending words or files never waits on or drops behind a late chunk.
      "./new-room-validation.js",
      "./sent-attachment-strip.js",
    ]],
    ["agent-settings.tsx", ["./submenu-aim.js", "./agent-settings-actions.js", "./use-choice-menu.js"]],
    ["dock.tsx", ["./use-choice-menu.js", "./tile-menu.js"]],
    ["dock-layer.tsx", ["./tile-menu.js"]],
    ["system-bar.tsx", ["./use-choice-menu.js", "./system-bar-windows-menu.js"]],
    ["skill-picker.tsx", ["./data/use-skills.js", "./data/skills-catalog-watch.js"]],
    ["data/use-app-sound.ts", ["./app-sound-runtime.js"]],
    ["data/use-inbox-answer.ts", ["./inbox-answer-send.js", "./inbox-mute.js"]],
    ["data/use-active-agent-calls.ts", ["./active-agent-calls-rpc.js", "./remote-call-actions.js"]],
    ["notification-app-opener.ts", ["./notification-center/open-inbox-target.js"]],
    ["passkey-card-on-screen.ts", ["./notification-center/inbox-questions-on-screen.js"]],
    ["lazy-surfaces.tsx", ["./overlay.js"]],
    ["new-room-dialog.tsx", ["./overlay.js"]],
    ["passkey-popup-chunk.tsx", ["./overlay.js"]],
    ["carry-layer.tsx", ["./overlay.js"]],
    ["calendar-clock.tsx", ["./overlay.js", "./data/use-calendar-events.js"]],
    ["phone-model-sheet-lazy.ts", ["./overlay.js"]],
  ]
  for (const [file, disallowed] of forbidden) {
    const specs = staticImportSpecifiers(readSource(file))
    for (const target of disallowed) {
      assert.equal(
        specs.includes(target),
        false,
        `${file} must keep ${target} out of static initial imports (found in ${JSON.stringify(specs)})`,
      )
    }
  }
})

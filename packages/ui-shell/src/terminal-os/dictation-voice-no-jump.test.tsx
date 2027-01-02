// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"

test("Place 39 DictationSettings renders VoiceCallsSettings synchronously inside the Settings chunk so Interrupt while speaking never jumps 350px on slow load", () => {
  const src = readFileSync(new URL("../../src/terminal-os/dictation-settings.tsx", import.meta.url), "utf8")
  assert.match(src, /import\s*\{\s*VoiceCallsSettings\s*\}\s*from\s*["']\.\/voice-calls-settings\.js["']/, "DictationSettings must import VoiceCallsSettings directly instead of a nested lazy chunk")
  assert.doesNotMatch(src, /import\s*\{[^}]*VoiceCallsSettings[^}]*\}\s*from\s*["']\.\/lazy-surfaces\.js["']/, "DictationSettings must not go through lazy-surfaces for VoiceCallsSettings")
})

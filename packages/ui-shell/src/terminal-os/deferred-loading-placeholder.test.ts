// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { paneStyles } from "./pane-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { filesStyles } from "./programs/files/files-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { vaultStyles } from "./programs/vault-styles.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"

test("shared Cause #1 + #3: LoadingMark keeps var(--panel) generally, transparent in named non-panel windows, and shares the 300ms deferred reveal with ap-skeleton", () => {
  assert.equal(loaderDelayMs, 300, "shared threshold for a genuinely slow load is 300ms")

  // .loading-mark keeps var(--panel) globally so translucent desktop windows do not bleed wallpaper while loading.
  const markRule = prototypeStyles.match(/\.terminal-os \.loading-mark\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(markRule, /background:\s*var\(--panel\)/, ".loading-mark keeps var(--panel) globally so translucent desktop windows never bleed wallpaper")

  // Named windows whose own mounted surface is --body-glass / --paper (not --panel) scope transparent locally by their own selector.
  const phoneRecentsMarkRule = phoneProgramStyles.match(/\.terminal-os \[data-phone-recents\] > \.loading-mark\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(phoneRecentsMarkRule, /background:\s*transparent/, "Phone Recents / Calls scopes transparent .loading-mark over its own surface")
  const filesMarkRule = filesStyles.match(/\.terminal-os \.files-window \.loading-mark\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(filesMarkRule, /background:\s*transparent/, "Files scopes transparent .loading-mark over its --body-glass surface")
  const settingsMarkRule = settingsWindowStyles.match(/\.terminal-os \.settings-view \.loading-mark\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(settingsMarkRule, /background:\s*transparent/, "Settings scopes transparent .loading-mark over its --body-glass surface")
  const vaultMarkRule = vaultStyles.match(/\.terminal-os \.vault-design \.loading-mark\s*\{([^}]+)\}/)?.[1] ?? ""
  assert.match(vaultMarkRule, /background:\s*transparent/, "Vault/Skills/Environment mounted surface scopes transparent .loading-mark over --body-glass")

  // ONE shared deferred reveal keyframe used by both .loading-mark (Cause #1) and .ap-skeleton (Cause #3).
  assert.match(
    prototypeStyles,
    /@keyframes deferred-placeholder-reveal\s*\{\s*from\s*\{\s*opacity:\s*0;\s*\}\s*to\s*\{\s*opacity:\s*1;\s*\}\s*\}/,
    "shared compositor-only deferred-placeholder-reveal keyframe exists in prototype-styles",
  )
  assert.match(
    markRule,
    /animation:\s*deferred-placeholder-reveal\b[^;]*calc\(var\(--ms\)\s*\*\s*300\)\s+both/,
    ".loading-mark delays visual reveal by 300ms using deferred-placeholder-reveal",
  )
  const skeletonRules = [...paneStyles.matchAll(/\.ap-skeleton\s*\{([^}]+)\}/g)].map(m => m[1]).join("\n")
  assert.match(
    skeletonRules,
    /animation:[^;]*deferred-placeholder-reveal\b[^;]*calc\(var\(--ms\)\s*\*\s*300\)\s+both/,
    ".ap-skeleton shares the exact same 300ms deferred-placeholder-reveal rule",
  )

  // Under prefers-reduced-motion: reduce, both keep the 300ms delay without motion (never flashing at t=0 and never stuck invisible).
  const protoReduced = prototypeStyles.match(/@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{([^}]*\.loading-mark[\s\S]*?)\}\s*(?:\n|$)/)?.[1] ?? ""
  assert.match(
    protoReduced,
    /\.terminal-os \.loading-mark\s*\{[^}]*animation:\s*deferred-placeholder-reveal\s+calc\(var\(--ms\)\s*\*\s*1\)\s+linear\s+calc\(var\(--ms\)\s*\*\s*300\)\s+both/,
    "reduced-motion preserves 300ms delayed reveal for .loading-mark without motion",
  )
  const paneReduced = [...paneStyles.matchAll(/@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{([^\n]+)\}/g)].map(m => m[1]).join("\n")
  assert.match(
    paneReduced,
    /\.ap-skeleton\s*\{[^}]*animation:\s*deferred-placeholder-reveal\s+calc\(var\(--ms\)\s*\*\s*1\)\s+linear\s+calc\(var\(--ms\)\s*\*\s*300\)\s+both/,
    "reduced-motion preserves 300ms delayed reveal for .ap-skeleton without breathing motion",
  )

  // DelayedLoadingMark already waited loaderDelayMs in JS and must mark LoadingMark revealed so it never double-delays to 600ms.
  const delayedSource = readFileSync(new URL("../../src/terminal-os/programs/files/delayed-loading-mark.tsx", import.meta.url), "utf8")
  assert.match(delayedSource, /data-loading-revealed="true"/, "DelayedLoadingMark avoids double-delaying LoadingMark")
  assert.match(
    prototypeStyles,
    /\.terminal-os \.loading-mark\[data-loading-revealed="true"\]\s*\{[^}]*animation:\s*none/,
    "already-delayed LoadingMark reveals immediately",
  )
})

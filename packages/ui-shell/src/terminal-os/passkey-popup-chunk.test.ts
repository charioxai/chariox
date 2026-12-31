// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { layers } from "@chariox/terminal-os-model"
import { terminalOsStyles } from "./styles.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"

test("row 1669: failed approval popup renders as a styled short-sheet with app-popup-body and sits above notification banners", () => {
  const source = readFileSync(new URL("../../src/terminal-os/passkey-popup-chunk.tsx", import.meta.url), "utf8")
  assert.match(source, /className="app-popup passkey-popup short-sheet"/, "failed approval overlay must use short-sheet so phone renders a styled bottom sheet instead of a full-height unstyled panel")
  assert.match(source, /<div className="app-popup-body"[^>]*>[\s\S]*?<ChunkLoadFailed message="This approval did not load\." autoFocus \/>[\s\S]*?<\/div>/, "ChunkLoadFailed must be wrapped in .app-popup-body for popup padding and layout")

  const bannerZ = notificationBannerStyles.match(/\.notification-banner-layer\s*\{[^}]*z-index:\s*var\(--([\w-]+)\);/)?.[1]
  const popupZ = terminalOsStyles.match(/\.passkey-popup-layer\s*\{[^}]*z-index:\s*var\(--([\w-]+)\);/)?.[1]
  assert.ok(bannerZ && bannerZ in layers, `notification banner z-index uses a bare layer token: ${bannerZ}`)
  assert.ok(popupZ && popupZ in layers, `passkey popup layer z-index uses a bare layer token: ${popupZ}`)
  assert.ok(
    layers[popupZ as keyof typeof layers] > layers[bannerZ as keyof typeof layers],
    `passkey-popup-layer (${popupZ}=${layers[popupZ as keyof typeof layers]}) must stack above notification-banner-layer (${bannerZ}=${layers[bannerZ as keyof typeof layers]}) so a notice banner cannot cover Reload Chariox`,
  )
  assert.match(phoneWorkSheetStyles, /\.passkey-popup-layer\[data-has-phone-sheet="true"\]/, "phone passkey sheet must stay above notification banners")
})

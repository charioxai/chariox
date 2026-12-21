// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Reset look: each in its OS's shortcut family (shortcuts.ts: Option+Shift+Command on the Mac, Alt+Shift on
 * Windows and Linux; not Control+Alt, which is AltGr). The boot script's listener takes it before any theme or React code runs, so it
 * works whatever a theme did to the screen; reserved-keys.ts lists it, no shortcut may use it and it cannot be rebound.
 */
export const resetLookKeys = { mac: "Alt+Shift+Meta+Backspace", pc: "Alt+Shift+Backspace" } as const satisfies Record<"mac" | "pc", string>

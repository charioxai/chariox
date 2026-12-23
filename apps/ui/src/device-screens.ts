// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The code a device's own page cannot do without. The shell draws these parts on demand, but Chrome keeps a part that failed for the life
// of the page: without the call screen no call shows, and each of the others takes the whole shell down once it is drawn. So the page
// loads them before it starts, while a reload still takes nothing from the person.
import { withWindowDecoders } from "@chariox/ui-shell/terminal-os/data/window-decoders"

const statusBarAndLockScreen = () => Promise.all([
  withWindowDecoders(import("@chariox/ui-shell/terminal-os/phone-status-bar")),
  import("@chariox/ui-shell/terminal-os/lock-screen"),
])

/** Drawn at every start: a page without them would be empty. A phone starts locked and shows its own status bar. */
export const loadScreensOfEveryStart = (phone: boolean) => Promise.all([
  import("@chariox/ui-shell/terminal-os/prompt-sound"),
  import("@chariox/ui-shell/terminal-os/prompt-voice-conversation"),
  phone ? statusBarAndLockScreen() : null,
])

/** Drawn only when they are needed: a page without one of them is better than none. */
export const loadScreensOnDemand = (phone: boolean) => Promise.all([
  withWindowDecoders(import("@chariox/ui-shell/terminal-os/programs/phone/incoming-call-surface")),
  import("@chariox/ui-shell/terminal-os/phone-keyboard/keyboard-view"),
  import("@chariox/ui-shell/terminal-os/sim-unlock-sheet"),
  phone ? null : statusBarAndLockScreen(),
])

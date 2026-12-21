// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether the top bar collapses until the pointer asks for it (the prototype's pin). A choice of this browser,
// like the theme, and the first paint already needs it.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

export const topBarStorageKey: ClientStorageKey<boolean> = {
  name: "chariox.os.v1.top-bar-auto-hide",
  parse: stored => stored === "true" ? true : stored === "false" ? false : undefined,
  serialize: value => String(value),
}

/** True when the person let the top bar collapse; the bar stays fixed until they do. */
export function loadTopBarAutoHide(storage: ClientStorage): boolean {
  return storage.read(topBarStorageKey) ?? false
}

export function saveTopBarAutoHide(storage: ClientStorage, autoHide: boolean): ClientStorageWrite {
  return storage.write(topBarStorageKey, autoHide)
}

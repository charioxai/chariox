// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether the window, pane and view headers are hidden to give their height to the content (headerless mode).
// A choice of this browser, like the top bar pin; the first paint already needs it.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

export const headersHiddenStorageKey: ClientStorageKey<boolean> = {
  name: "chariox.os.v1.headers-hidden",
  parse: stored => stored === "true" ? true : stored === "false" ? false : undefined,
  serialize: value => String(value),
}

/** True when the person hid the headers; they show until they do. */
export function loadHeadersHidden(storage: ClientStorage): boolean {
  return storage.read(headersHiddenStorageKey) ?? false
}

export function saveHeadersHidden(storage: ClientStorage, hidden: boolean): ClientStorageWrite {
  return storage.write(headersHiddenStorageKey, hidden)
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"

import type { Store } from "@chariox/terminal-domain"

/** Reads a domain store; the component renders again when the store changes. */
export function useStore<T>(store: Pick<Store<T>, "get" | "subscribe">): T {
  return useSyncExternalStore(store.subscribe, store.get)
}

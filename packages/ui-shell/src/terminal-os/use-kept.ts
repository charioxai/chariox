// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState } from "react"
import { keepIdentity } from "@chariox/terminal-domain"

/** `value`, except that what is equal to the drawing before is the same object, so what is memoized on it is not drawn again. */
export function useKept<T>(value: T): T {
  const kept = useRef(value)
  kept.current = keepIdentity(kept.current, value)
  return kept.current
}

/** The same functions in every drawing; each runs as the latest drawing defined it. */
export function useSteadyActions<T extends { readonly [Name in keyof T]: (...args: never[]) => unknown }>(actions: T): T {
  const latest = useRef(actions)
  latest.current = actions
  const [steady] = useState(() => Object.fromEntries((Object.keys(actions) as (keyof T)[]).map(name => [name, (...args: never[]) => latest.current[name](...args)])) as T)
  return steady
}

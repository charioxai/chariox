// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"

/**
 * How long a control that waits for its kernel may say "Loading…". After that it settles into a plain, stable
 * state (the control's own name, or a dash) and fills in by itself if the kernel answers later. Never an error.
 */
export const loadingPatience = { ms: 8_000 }

/** True while `pending` has lasted less than the patience; `key` starts the wait over (a different kernel). */
export function useStillLoading(pending: boolean, key: string): boolean {
  const [expired, setExpired] = useState<{ readonly key: string } | null>(null)
  useEffect(() => {
    if (!pending) { setExpired(null); return }
    setExpired(current => current?.key === key ? current : null)
    const timer = setTimeout(() => setExpired({ key }), loadingPatience.ms)
    return () => clearTimeout(timer)
  }, [pending, key])
  return pending && expired?.key !== key
}

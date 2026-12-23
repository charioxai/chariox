// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person a device's own page belongs to. Everything the page keeps in the browser (unsent prompts, sent prompts, windows,
// records) is stored under this name, so the next person who signs in on the device reads nothing of the one before.
import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

interface DevicePeople {
  /** The first account seen on this device. It keeps the name used before anyone signed in, and so everything stored under it. */
  readonly first: string
  /** The last account seen. Signed out, the device is still theirs. */
  readonly current: string
}

const peopleKey = (kernelId: string): ClientStorageKey<DevicePeople> => ({
  name: `chariox.os.v1.local-people:${kernelId}`,
  parse(stored) {
    try {
      const people = JSON.parse(stored) as Partial<DevicePeople> | null
      return typeof people?.first === "string" && typeof people.current === "string" ? { first: people.first, current: people.current } : undefined
    } catch { return undefined }
  },
  serialize: JSON.stringify,
})

/** How long a page waits for its own kernel to name the account before it opens for the last person seen. */
const accountWaitMs = 3_000

/** The name this page stores under, known before anything stored is shown. */
export async function localUiPerson(deps: {
  readonly kernelId: string
  readonly storage: ClientStorage
  /** The account this device is signed in to, or null; fails when the kernel does not say. */
  readonly account: () => Promise<string | null>
  /** Opens the page anew: the kernel named another person after the page had opened. */
  readonly reload: () => void
  readonly waitMs?: number
}): Promise<string> {
  const key = peopleKey(deps.kernelId)
  const known = deps.storage.read(key)
  const nameOf = (people: DevicePeople | undefined) =>
    !people || people.current === people.first ? `local-ui:${deps.kernelId}` : `local-ui:${deps.kernelId}:${people.current}`
  const answered = deps.account().catch(() => null).then(account => {
    if (account === null || account === known?.current) return { name: nameOf(known), saved: false }
    const people = { first: known?.first ?? account, current: account }
    return { name: nameOf(people), saved: deps.storage.write(key, people).saved }
  })
  // Before a first account every answer leads to the same name, so nothing waits for it.
  if (!known) return nameOf(known)
  let timer: ReturnType<typeof setTimeout> | undefined
  const late = new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), deps.waitMs ?? accountWaitMs) })
  const answer = await Promise.race([answered, late])
  clearTimeout(timer)
  if (answer) return answer.name
  // Only a name that was saved is found again after the reload.
  void answered.then(({ name, saved }) => { if (saved && name !== nameOf(known)) deps.reload() })
  return nameOf(known)
}

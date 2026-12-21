// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the client keeps its copy of the person document between page loads: one copy per signed-in person, shared by every tab of the
// browser profile. Only the browser adapter touches IndexedDB; the domain sees this port.
import type { PersonDocCopy } from "../person-doc/person-doc-copy.js"

export interface PersonDocPersistence {
  read(principal: string): Promise<PersonDocCopy | undefined>
  /**
   * Replaces the copy of `principal` with what `change` makes of the stored one, in one transaction that every tab of the profile goes
   * through: the clock it advances is the stored one, so two tabs never issue the same stamp. `change` runs synchronously.
   */
  update(principal: string, change: (stored: PersonDocCopy | undefined) => PersonDocCopy): Promise<PersonDocCopy>
  /** Another tab changed the copy of `principal`; this tab's own updates are not reported back. */
  onExternalChange(listener: (principal: string) => void): () => void
}

/** A copy for this page only, for a browser without IndexedDB and for tests. */
export function memoryPersonDocPersistence(): PersonDocPersistence {
  const copies = new Map<string, PersonDocCopy>()
  return {
    read: async principal => copies.get(principal),
    update: async (principal, change) => {
      const next = change(copies.get(principal))
      copies.set(principal, next)
      return next
    },
    onExternalChange: () => () => {},
  }
}

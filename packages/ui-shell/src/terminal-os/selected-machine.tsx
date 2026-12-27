// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine the person picked in the top bar, read by every machine service (Terminal, Browser, Vault, the Apps launcher, the dock openers, machine settings).
// A Room never reads it: it follows its agent's machine.
import { createContext, useCallback, useContext, useMemo, useRef, useState } from "react"
import { readSelectedMachine, resolveSelectedMachine, retainSelectedMachineDefault, saveSelectedMachine, type ClientStorage, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"

export interface SelectedMachine {
  /** The machine every service shows; null while the person has none. */
  readonly kernel: OutlineKernel | null
  readonly handset?: KernelId | null
  readonly select: (id: KernelId) => void
}

export const SelectedMachineContext = createContext<SelectedMachine | null>(null)

export function useSelectedMachine(): SelectedMachine {
  const selected = useContext(SelectedMachineContext)
  if (!selected) throw new Error("useSelectedMachine needs the shell's SelectedMachineContext.Provider above it")
  return selected
}

/** The shell root's state behind the context: the stored pick of this person, resolved against the machines the shell lists; `own` is the machine this client runs on, the default. */
export function useSelectedMachineState(storage: ClientStorage, principal: string | null, outline: readonly OutlineKernel[], own: KernelId | null, handset = false): SelectedMachine {
  const [chosen, setChosen] = useState<{ readonly principal: string | null; readonly kernel: KernelId } | null>(null)
  const stored = useMemo(() => principal === null ? null : readSelectedMachine(storage, principal), [storage, principal])
  // A kiosk starts on this phone. A deliberate choice in this session still wins.
  const picked = chosen?.principal === principal ? chosen.kernel : handset ? own : null
  const shownRef = useRef<{ readonly principal: string | null; readonly kernel: KernelId } | null>(null)
  const previousDefault = shownRef.current?.principal === principal ? shownRef.current.kernel : null
  const kernel = useMemo(() => resolveSelectedMachine(picked, outline, own, stored, previousDefault), [picked, outline, own, stored, previousDefault])
  const retainedDefault = retainSelectedMachineDefault(previousDefault, kernel)
  shownRef.current = retainedDefault ? { principal, kernel: retainedDefault } : null
  const select = useCallback((id: KernelId) => {
    setChosen({ principal, kernel: id })
    if (principal !== null) saveSelectedMachine(storage, principal, id)
  }, [storage, principal])
  return useMemo(() => ({ kernel, select }), [kernel, select])
}

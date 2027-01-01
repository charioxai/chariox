// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine chosen in the top bar, read by every machine service. Saved at once: every tab keeps its own, also across
// its reload, and a new tab starts on the one chosen last.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react"
import { machineAnswered, machineProvedUnusable, readSelectedMachineEntry, resolveSelectedMachine, saveSelectedMachine, type ClientStorage, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"

/** A missing chip can mean discovery is still in progress or the account has no machine. */
export type MachineChoice =
  | { readonly kernel: null; readonly waiting: true }
  | { readonly kernel: OutlineKernel | null; readonly waiting?: false }

export type SelectedMachine = MachineChoice & {
  readonly handset?: KernelId | null
  readonly select: (id: KernelId) => void
}

export const SelectedMachineContext = createContext<SelectedMachine | null>(null)

export function useSelectedMachine(): SelectedMachine {
  const selected = useContext(SelectedMachineContext)
  if (!selected) throw new Error("useSelectedMachine needs the shell's SelectedMachineContext.Provider above it")
  return selected
}

/** Bounded wait for the default assistant's machine on a first load with no saved choice before showing a reachable fallback (without saving it). */
export const defaultMachineSettleTimeoutMs = 3_000

/** The shell root's state behind the context: saved at once when shown, waits for a missing saved machine until the full directory arrives. */
export function useSelectedMachineState(storage: ClientStorage, principal: string | null, outline: readonly OutlineKernel[], own: KernelId | null, handset = false, directoryReady = true, defaultAssistantKernel: KernelId | null = null, assistantsSettled = true): SelectedMachine {
  const [chosen, setChosen] = useState<{ readonly principal: string | null; readonly kernel: KernelId; readonly name?: string; readonly explicit?: boolean; readonly provisional?: boolean } | null>(null)
  const stored = useMemo(() => principal === null ? null : readSelectedMachineEntry(storage, principal), [storage, principal])
  const outlineRef = useRef(outline)
  outlineRef.current = outline
  // A kiosk starts on this phone (even when the launcher identity arrives late). An explicit pick in this session still wins.
  const samePrincipal = chosen?.principal === principal
  const savedRef = useRef<{ readonly principal: string; readonly id: KernelId; readonly name: string } | null>(null)
  // A default the page showed by itself and has not saved is given up once it proves to be one nobody can choose.
  const shownByItself = samePrincipal && !chosen.explicit && chosen.kernel !== stored?.id && chosen.kernel !== savedRef.current?.id
  const unusable = shownByItself && machineProvedUnusable(outline.find(k => k.id === chosen.kernel))
  const picked = samePrincipal && chosen.explicit ? chosen.kernel : handset ? own : samePrincipal && !unusable ? chosen.kernel : null
  const want = picked ?? stored?.id ?? null
  const wantPresent = Boolean(want && outline.some(k => k.id === want))
  const waitingForDefault = directoryReady && !handset && !own && !assistantsSettled && outline.length > 1 && !wantPresent
  const [settleTimedOut, setSettleTimedOut] = useState(false)
  useEffect(() => {
    if (!waitingForDefault) { setSettleTimedOut(false); return }
    const timer = setTimeout(() => setSettleTimedOut(true), defaultMachineSettleTimeoutMs)
    return () => clearTimeout(timer)
  }, [waitingForDefault, principal])
  const defaultAllowed = directoryReady && (assistantsSettled || settleTimedOut || outline.length <= 1)
  const resolved = useMemo(
    () => resolveSelectedMachine(picked, outline, own, stored?.id ?? null, directoryReady, defaultAssistantKernel, defaultAllowed),
    [picked, outline, own, stored?.id, directoryReady, defaultAssistantKernel, defaultAllowed],
  )
  const waiting = useMemo<OutlineKernel | null>(() => {
    if (resolved || !want || directoryReady) return null
    const name = (samePrincipal ? chosen.name : undefined) ?? stored?.name ?? want
    return {
      id: want, name, machineName: name, lastSeenAt: null,
      connectivity: { state: "connecting" }, connectivityLabel: "Connecting…",
      machinePresence: "unknown", availability: { machineUp: false, shown: false, listed: false },
      roomList: { state: "loading" }, unreadAgentCount: 0, projects: [],
    }
  }, [resolved, want, directoryReady, samePrincipal, chosen?.name, stored?.name])
  const kernel = resolved ?? waiting
  const provisional = Boolean(samePrincipal && chosen.provisional && resolved && chosen.kernel === resolved.id)
  const canPersistDefault = Boolean(
    resolved && !provisional && (
      (want && resolved.id === want)
      || (own && resolved.id === own)
      || assistantsSettled
      || (directoryReady && outline.length === 1)
    ),
  )
  useEffect(() => {
    if (!resolved) return
    // Once a machine is shown (including a timeout fallback), keep it for the life of this page so a late default never jumps under the person's hands.
    if (!handset && (!samePrincipal || chosen.kernel !== resolved.id)) {
      setChosen({ principal, kernel: resolved.id, name: resolved.name, ...(!canPersistDefault ? { provisional: true } : {}) })
    }
    if (!canPersistDefault || principal === null || handset) return
    // A default nobody chose is saved once its machine has answered: a link still connecting may prove it needs an update.
    if (stored?.id !== resolved.id && !(samePrincipal && chosen.explicit) && !machineAnswered(resolved)) return
    // Showing the saved machine again is no new choice: a tab that reloads leaves the one chosen last for the next new tab.
    if (!savedRef.current && stored?.id === resolved.id && stored.name === resolved.name) return
    if (savedRef.current?.principal === principal && savedRef.current.id === resolved.id && savedRef.current.name === resolved.name) return
    savedRef.current = { principal, id: resolved.id, name: resolved.name }
    saveSelectedMachine(storage, principal, resolved.id, resolved.name)
  }, [resolved, canPersistDefault, principal, handset, storage, samePrincipal, chosen, stored?.id])
  const select = useCallback((id: KernelId) => {
    const name = outlineRef.current.find(k => k.id === id)?.name
    setChosen({ principal, kernel: id, ...(name ? { name } : {}), explicit: true })
    if (principal !== null) {
      savedRef.current = name ? { principal, id, name } : null
      saveSelectedMachine(storage, principal, id, name)
    }
  }, [storage, principal])
  const pending = !directoryReady || (waitingForDefault && !settleTimedOut)
  return useMemo<SelectedMachine>(() => !kernel && pending ? { kernel: null, waiting: true, select } : { kernel, select }, [kernel, pending, select])
}

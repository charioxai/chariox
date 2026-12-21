// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which machine an entry or a record comes from when one machine imports into another.
import type { KernelId } from "../platform/kernel-link.js"
import type { EnvironmentEntryRef, ProjectEnvironmentView } from "./project-environment.js"

/** One connected machine and what it last answered for the Project. */
export interface MachineEnvironment {
  readonly id: KernelId
  readonly environment: ProjectEnvironmentView | null
}

/** The entries of this machine's record that it lacks. */
export function missingEntries(view: ProjectEnvironmentView): readonly EnvironmentEntryRef[] {
  const out: EnvironmentEntryRef[] = []
  for (const secret of view.secrets) {
    if (secret.presence === "missing") out.push({ kind: "secret", name: secret.name })
  }
  for (const file of view.files) {
    if (file.presence === "missing") out.push({ kind: "file", name: file.path })
  }
  for (const mcp of view.mcps) {
    if (mcp.source.kind === "registration" && mcp.presence === "missing") out.push({ kind: "mcp", name: mcp.name })
  }
  for (const skill of view.skills) {
    if (skill.source.kind === "registration" && skill.presence === "missing") out.push({ kind: "skill", name: skill.name })
  }
  return out
}

const holds = (view: ProjectEnvironmentView, entry: EnvironmentEntryRef): boolean => {
  switch (entry.kind) {
    case "secret": return view.secrets.some(secret => secret.name === entry.name && secret.presence === "present")
    case "file": return view.files.some(file => file.path === entry.name && file.presence === "present")
    case "mcp": return view.mcps.some(mcp => mcp.name === entry.name && mcp.source.kind === "registration" && mcp.presence === "present")
    case "skill": return view.skills.some(skill => skill.name === entry.name && skill.source.kind === "registration" && skill.presence === "present")
  }
}

/** When Setup last ended there, 0 if it never did; a machine set up recently is the likelier source. */
const lastSetupMs = (view: ProjectEnvironmentView): number => {
  const { setupState } = view
  return setupState.state === "notRun" || setupState.state === "running" ? 0 : setupState.endedAtMs
}

/** Prefers the machine the person is on, then the machine set up most recently. */
function bestOf(candidates: readonly MachineEnvironment[], preferred: KernelId): KernelId | null {
  let best: MachineEnvironment | null = null
  let bestSetupMs = -Infinity
  for (const machine of candidates) {
    if (machine.id === preferred) return preferred
    const setupMs = lastSetupMs(machine.environment!)
    if (best === null || setupMs > bestSetupMs) {
      best = machine
      bestSetupMs = setupMs
    }
  }
  return best?.id ?? null
}

/** The machine one missing entry is imported from, or null when no other machine holds it. */
export function importSourceFor(machines: readonly MachineEnvironment[], target: KernelId, entry: EnvironmentEntryRef, preferred: KernelId): KernelId | null {
  const candidates: MachineEnvironment[] = []
  for (const machine of machines) {
    if (machine.id !== target && machine.environment !== null && holds(machine.environment, entry)) {
      candidates.push(machine)
    }
  }
  return bestOf(candidates, preferred)
}

function countSupplied(
  env: ProjectEnvironmentView,
  wantedSecrets: ReadonlySet<string>,
  wantedFiles: ReadonlySet<string>,
  wantedMcps: ReadonlySet<string>,
  wantedSkills: ReadonlySet<string>,
): number {
  let supplied = 0
  if (wantedSecrets.size > 0) {
    const matched = new Set<string>()
    for (const secret of env.secrets) {
      if (secret.presence !== "present") continue
      const name = secret.name
      if (wantedSecrets.has(name) && !matched.has(name)) {
        matched.add(name)
        supplied += 1
      }
    }
  }
  if (wantedFiles.size > 0) {
    const matched = new Set<string>()
    for (const file of env.files) {
      if (file.presence !== "present") continue
      const path = file.path
      if (wantedFiles.has(path) && !matched.has(path)) {
        matched.add(path)
        supplied += 1
      }
    }
  }
  if (wantedMcps.size > 0) {
    const matched = new Set<string>()
    for (const mcp of env.mcps) {
      if (mcp.source.kind !== "registration" || mcp.presence !== "present") continue
      const name = mcp.name
      if (wantedMcps.has(name) && !matched.has(name)) {
        matched.add(name)
        supplied += 1
      }
    }
  }
  if (wantedSkills.size > 0) {
    const matched = new Set<string>()
    for (const skill of env.skills) {
      if (skill.source.kind !== "registration" || skill.presence !== "present") continue
      const name = skill.name
      if (wantedSkills.has(name) && !matched.has(name)) {
        matched.add(name)
        supplied += 1
      }
    }
  }
  return supplied
}

/**
 * The machine Update imports from: one that has a newer record, else the one that holds the most of what this machine lacks.
 * Null when no other machine can give anything.
 */
export function updateSource(machines: readonly MachineEnvironment[], target: KernelId, preferred: KernelId): KernelId | null {
  let here: ProjectEnvironmentView | null = null
  const others: MachineEnvironment[] = []
  for (const machine of machines) {
    if (machine.id === target) {
      if (here === null) here = machine.environment
    } else if (machine.environment !== null) {
      others.push(machine)
    }
  }
  if (!here) return null
  let newestRevision = here.revision
  let newest: MachineEnvironment[] = []
  for (const machine of others) {
    const revision = machine.environment!.revision
    if (revision > newestRevision) {
      newestRevision = revision
      newest = [machine]
    } else if (revision === newestRevision && revision > here.revision) {
      newest.push(machine)
    }
  }
  if (newest.length > 0) {
    return bestOf(newest, preferred)
  }
  const wantedSecrets = new Set<string>()
  const wantedFiles = new Set<string>()
  const wantedMcps = new Set<string>()
  const wantedSkills = new Set<string>()
  for (const entry of missingEntries(here)) {
    if (entry.kind === "secret") wantedSecrets.add(entry.name)
    else if (entry.kind === "file") wantedFiles.add(entry.name)
    else if (entry.kind === "mcp") wantedMcps.add(entry.name)
    else wantedSkills.add(entry.name)
  }
  if (wantedSecrets.size === 0 && wantedFiles.size === 0 && wantedMcps.size === 0 && wantedSkills.size === 0) {
    return null
  }
  let most = 0
  let bestMachines: MachineEnvironment[] = []
  for (const machine of others) {
    const count = countSupplied(machine.environment!, wantedSecrets, wantedFiles, wantedMcps, wantedSkills)
    if (count > most) {
      most = count
      bestMachines = [machine]
    } else if (count === most && count > 0) {
      bestMachines.push(machine)
    }
  }
  return most === 0 ? null : bestOf(bestMachines, preferred)
}

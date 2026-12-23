// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useReducer } from "react"

import type { KernelId, MachineEnvironment, ProjectEnvironmentModel } from "@chariox/terminal-domain"

type Models = ReadonlyMap<KernelId, ProjectEnvironmentModel>
const answers = (models: Models): readonly MachineEnvironment[] => [...models].map(([id, model]) => ({ id, environment: model.state.get().environment }))

function subscribeEnvironment(model: ProjectEnvironmentModel, changed: () => void): () => void {
  let previous = model.state.get().environment
  return model.state.subscribe(() => {
    const next = model.state.get().environment
    if (next !== previous) {
      previous = next
      changed()
    }
  })
}

/** What every machine last answered for each Project; the lists render again whenever one of them changes. */
export function useProjectMachineEnvironments(projects: ReadonlyMap<string, Models>): ReadonlyMap<string, readonly MachineEnvironment[]> {
  const [, changed] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    const unsubscribe: (() => void)[] = []
    for (const models of projects.values()) {
      for (const model of models.values()) unsubscribe.push(subscribeEnvironment(model, changed))
    }
    return () => { for (const stop of unsubscribe) stop() }
  }, [projects])
  return new Map([...projects].map(([projectId, models]) => [projectId, answers(models)] as const))
}

/** What every machine last answered for the Project; the list renders again whenever one of them changes. */
export function useMachineEnvironments(models: Models): readonly MachineEnvironment[] {
  const [, changed] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    const unsubscribe: (() => void)[] = []
    for (const model of models.values()) unsubscribe.push(subscribeEnvironment(model, changed))
    return () => { for (const stop of unsubscribe) stop() }
  }, [models])
  return answers(models)
}

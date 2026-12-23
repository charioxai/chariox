// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel-backed AssistantsController (Row 1134, protocol 1041).
// Projects live assistants from Navigator's reactive stores and lazy-loads action RPCs on demand.
import { personAssistantRows } from "../navigator/assistants-store.js"
import type { Navigator } from "../navigator/navigator.js"
import { createStore } from "../store.js"
import type {
  AssistantCreateOptions, AssistantEnsureDefaultResult, AssistantsController, PersonAssistantRow,
} from "./assistants.js"

const loadActions = () => import("./kernel-assistants-actions.js")

export function createKernelAssistantsController(
  navigator: Pick<Navigator, "assistants" | "kernels" | "requestKernel" | "applyAssistantResult" | "onClose">,
): AssistantsController & { readonly dispose: () => void } {
  const derive = () => personAssistantRows(navigator.assistants.get(), navigator.kernels.get())
  const rows = createStore<readonly PersonAssistantRow[]>(derive())
  const sync = () => { rows.update(() => derive()) }
  const stopAssistants = navigator.assistants.subscribe(sync)
  const stopKernels = navigator.kernels.subscribe(sync)
  const stopClose = navigator.onClose?.(() => {
    stopAssistants()
    stopKernels()
  })
  const dispose = () => {
    stopAssistants()
    stopKernels()
    stopClose?.()
  }

  const create = async (options: AssistantCreateOptions): Promise<PersonAssistantRow> =>
    (await loadActions()).createKernelAssistant(navigator, options)

  const ensureDefault = async (
    options: Omit<AssistantCreateOptions, "name" | "makeDefault">,
  ): Promise<AssistantEnsureDefaultResult> =>
    (await loadActions()).ensureDefaultKernelAssistant(navigator, rows.get(), options)

  const setDefault = async (key: string): Promise<void> =>
    (await loadActions()).setDefaultKernelAssistant(navigator, key)

  const rename = async (key: string, name: string): Promise<void> =>
    (await loadActions()).renameKernelAssistant(navigator, key, name)

  const remove = async (key: string): Promise<void> =>
    (await loadActions()).removeKernelAssistant(navigator, key)

  const replace = (next: readonly PersonAssistantRow[]): void => {
    rows.update(() => [...next])
  }

  return { rows, create, ensureDefault, setDefault, rename, remove, replace, dispose }
}

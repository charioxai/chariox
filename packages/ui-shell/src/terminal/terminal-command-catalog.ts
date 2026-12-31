// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

type TerminalCommandCatalogNodeKind = "group" | "command" | "prompt_prefix" | "dynamic"
type TerminalCommandCatalogExecutionTarget = "kernel" | "terminal_local" | "prompt_prefix"
type TerminalCommandCatalogSurface = "session" | "room_list" | "workflow_screen"

type TerminalCommandCatalogNode = {
  readonly id: string
  readonly label: string
  readonly description: string
  readonly value: string
  readonly kind: TerminalCommandCatalogNodeKind
  readonly execution_target: TerminalCommandCatalogExecutionTarget
  readonly surfaces: readonly TerminalCommandCatalogSurface[]
  readonly search_aliases?: readonly string[]
  readonly intents?: readonly string[]
  readonly examples?: readonly string[]
  readonly dynamic_source?: string | null
  readonly children?: readonly TerminalCommandCatalogNode[]
}

export type TerminalCommandCatalog = {
  readonly revision: string
  readonly nodes: readonly TerminalCommandCatalogNode[]
}

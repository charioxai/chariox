// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"

export type PhoneStartState = {
  search?: string
  /** The agent at the top of the list when it closed, and how far above the edge it began. None: the list stood at its top. */
  place?: { readonly id: string; readonly offset: number }
  opened?: { kernel: KernelId; room?: string; project?: string }
}

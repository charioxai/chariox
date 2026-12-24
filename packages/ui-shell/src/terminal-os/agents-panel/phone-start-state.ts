// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"

/** A row of the list, where it begins below the list's top edge, and the group it stands in. */
export type ListPlace = { readonly id: string; readonly offset: number; readonly section?: string }

export type PhoneStartState = {
  search?: string
  /** The agents the list showed when it closed, from its top edge down. None: the list stood at its top. */
  place?: readonly ListPlace[]
  opened?: { kernel: KernelId; room?: string; project?: string }
}

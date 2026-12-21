// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"

export type PhoneStartState = {
  search?: string
  opened?: { kernel: KernelId; room?: string; project?: string }
}

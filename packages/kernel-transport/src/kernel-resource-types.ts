// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** One resource a window shows on the kernel resource feed, with the revision of the copy this client holds. */
export interface KernelResourceWatch {
  readonly resource: string
  readonly params: Readonly<Record<string, unknown>>
  readonly known_revision: string | null
}

/** A watch the kernel will not answer (unknown resource, bad params, or one the caller may not read). */
export interface KernelResourceRefusal {
  readonly resource: string
  readonly params: unknown
  readonly code: string
  readonly message: string
}

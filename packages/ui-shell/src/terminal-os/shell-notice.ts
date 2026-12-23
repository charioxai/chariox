// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export interface ShellNotice {
  readonly id: string
  readonly message: string
}

export type ShellNoticeSource = (receive: (notices: readonly ShellNotice[]) => void) => () => void

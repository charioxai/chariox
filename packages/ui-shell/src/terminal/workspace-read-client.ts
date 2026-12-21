// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

export type WorkspaceReadClient = {
  isCurrent(): boolean
  send<T>(request: unknown): Promise<T>
}

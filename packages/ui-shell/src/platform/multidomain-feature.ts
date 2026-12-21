// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The composition root supplies any hosted rollout policy before mounting the shell.
let enabled = () => true

export function configureAppViews(available: () => boolean): void {
  enabled = available
}

export function multidomainEnabled(): boolean {
  return enabled()
}

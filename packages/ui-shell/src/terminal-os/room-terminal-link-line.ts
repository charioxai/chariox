// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLinkStatus } from "@chariox/terminal-domain"

/** What an empty Room terminal pane says about its kernel, from the one shared link state; nothing while the link is only connecting or reconnecting. */
export const terminalLinkLine = (link: KernelLinkStatus | null | undefined): string | null => {
  if (link?.state === "unreachable") return "This machine can't be reached right now."
  if (link?.state === "needs-update") return "Update Chariox on this machine to use its terminals."
  return null
}

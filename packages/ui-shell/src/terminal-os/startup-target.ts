// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "@chariox/terminal-domain"
import { normalizePathname } from "../route-manifest.js"

/** What the address the page was opened on asks the shell to do once: open a Room or one of its Workflows, or accept an invite and open the Room it joins. */
export type StartupTarget =
  | { readonly kind: "room"; readonly kernel: string | null; readonly session: string; readonly agent: string | null }
  | { readonly kind: "workflow"; readonly kernel: string | null; readonly session: string; readonly workflow: string }
  | { readonly kind: "settings" }


/** A Room the accepted invite joins, or a sentence to show when the invite opens no Room (a collaborator invite lets the person be added to Rooms later). */
export type InviteAcceptance =
  | { readonly kind: "room"; readonly kernelId: KernelId; readonly sessionId: string; readonly userId: string; readonly localInviteToken: string }
  | { readonly kind: "notice"; readonly message: string }

export type InviteIntent = { readonly kind: "accept"; readonly accept: () => Promise<InviteAcceptance> } | { readonly kind: "unavailable" }

/** Turns an address into a one-time invitation intent. */
export interface InviteHost {
  read(href: string): InviteIntent | null
}

export function startupTarget(href: string): StartupTarget | null {
  const url = new URL(href), path = normalizePathname(url.pathname), query = url.searchParams
  const session = query.get("session")?.trim()
  if (path === "/terminal" && session) return { kind: "room", kernel: query.get("kernel")?.trim() || null, session, agent: query.get("agent")?.trim() || null }
  const workflow = query.get("workflow")?.trim()
  if (path === "/workflows" && session && workflow) return { kind: "workflow", kernel: query.get("kernel")?.trim() || null, session, workflow }
  return path === "/settings" ? { kind: "settings" } : null
}

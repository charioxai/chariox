// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// The oldest kernel this web can open a machine on, and what a kernel older than that looks like to the link.

/** Protocol 1023 names the Room's agent work as work (`ListFinishedRoomWork` answers `FinishedRoomWork`, `agent_work` rows carry
 * `work_id`) and reports finished work as `completed`; the Room history, goals and waits read only these names.
 * Protocol 1018 requires the current task failure reason, typed command and copy-wait runtime contracts.
 * Protocol 1017 requires the individual card type and presentation, canonical subscription errors and the time-limit-ended tree warning.
 * Protocol 1014 (provisional, restamped at merge) carries the Browser mirror's hover moves, leaves and right clicks, and
 * whether the page takes the wheel (`page_wheel`).
 * Protocol 1013 confirms prompt submissions and queue controls with typed receipts. The Room feed supplies their visible state.
 * It also holds the source Vault unlock through a machine copy without provider sign-ins.
 * Protocol 1012 is Landing 12: a card decision is answered with a small acknowledgement carrying `choice_id` (the web reads no Room
 * state from it; an older kernel's reply is refused as unconfirmed), the exact input on an App confirmation card (`AppConfirmationFrame.input`, which the web requires; a card
 * without it would fall back to generic choices), the person's Inbox and notification subscriptions, watchers as notification sources, the
 * owner's Vault Kind and Use edit, a provider login from a Vault entry, Browser Tab icons by `favicon_hash`, a managed copy of several
 * Projects (`developmentSetup.kind: "source_projects"`; the single-Project `source_project` request is gone, so a kernel below 1012 cannot
 * receive a multi-project copy) and whether a workspace folder is empty (`workspace_empty` on the worktree listing; without it the New Room
 * checkbox that starts a private repository cannot tell), the directory of each machine the machine list carries and the directory the
 * list itself reads, so the page applies the account's membership only to its own directory's machines, and machine presence: a machine is
 * online or reconnecting and the machines gone for good are in their own offline list; Remove forgets one. Landing 12 also supplies
 * compact job summaries with per-job read errors. Protocol 1011 names the Room list `room_list` (`GetRoomListSnapshot` answers `RoomListSnapshot`, the subscription scope is `room_list`); earlier list names are gone. Protocol 1008 answers an idle Browser `state_wait` or `mirror_next` parked for up to ten seconds (an older kernel refuses the longer wait) and a `state_wait` that ended without a change with its revision only. Protocol 1007 supplies native Files changes (`file_changes` on the resource feed); this client has no file polling fallback. Protocol 1006 adds the kernel resource feed (`kernel_resources`: Vault status and entries, accounts and Room Apps arrive only on it) and
 * carries one terminal byte stream per Room, which the per-view metadata streams share. Protocol 1005 defines Files directory offsets, file
 * revisions and file transfers, and 1004 added Room setup (`CreateSession.setup`: Git, worktree, publish). Older kernels cannot serve what this web sends. */
export const webMinimumKernelProtocol = 1023

/** The kernel reported a protocol below the web's minimum, or none at all (`protocol` null): it needs an update, and no retry changes that. */
export class KernelNeedsUpdate extends Error {
  constructor(readonly protocol: number | null) { super(protocol === null ? "The machine did not report its protocol. Update the machine and reconnect." : `The machine's protocol ${protocol} is older than ${webMinimumKernelProtocol}. Update the machine.`) }
}

/** Throws `KernelNeedsUpdate` for a protocol this web cannot open. */
export function requireWebKernelProtocol(protocol: number | null | undefined): void {
  if (typeof protocol !== "number" || protocol < webMinimumKernelProtocol) throw new KernelNeedsUpdate(typeof protocol === "number" ? protocol : null)
}

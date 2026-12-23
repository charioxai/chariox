// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A machine's own name (row 1032): the kernel keeps what the person chose, else the OS's name, and every client and agent reads it from there.

/** `null` goes back to the OS's name. */
export const setMachineNameRequest = (name: string | null) => ({ SetMachineName: { name } }) as const

/** The kernel confirms with `MachineNameSet`; anything else, or a refusal, is not a rename. */
export const machineNameSet = (reply: unknown): boolean => typeof reply === "object" && reply !== null && "MachineNameSet" in reply

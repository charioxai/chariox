// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

const gigabytes = (mebibytes: string) => `${new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(Number(mebibytes) / 1024)} GB`

export function isSlicesNotSetUpFailure(raw: string | null | undefined): boolean {
  return typeof raw === "string" && /admission lock/i.test(raw)
}

/**
 * What a person reads when a slice cannot start or stop. The machine answers with the words of Docker and the operating system;
 * null when it is none of the known causes and the general wording has to do.
 */
export function sliceFailureReason(raw: string, machineName?: string | null): string | null {
  const machine = machineName?.trim() || "the machine"
  if (isSlicesNotSetUpFailure(raw)) return `Slices aren’t set up on ${machine} yet.`
  if (/docker is required for local docker slices/i.test(raw)) return `Docker isn’t installed on ${machine}.`
  if (/docker is not running|cannot connect to the docker daemon|docker (?:daemon is not ready|broker is unavailable)/i.test(raw)) return `Docker isn’t running on ${machine}.`
  const memory = /slice needs (\d+) MiB but Docker has (\d+) MiB safely available/i.exec(raw)
  if (memory) return `it needs ${gigabytes(memory[1]!)} of memory and ${machine} has ${gigabytes(memory[2]!)} free. Stop another slice, or give this one less memory.`
  if (/slice image `[^`]*` is missing/i.test(raw)) return `its image is missing on ${machine}.`
  if (/slice docker provisioner not found/i.test(raw)) return `the Chariox installation on ${machine} is incomplete. Install Chariox there again.`
  if (/no space left on device/i.test(raw)) return `the disk of ${machine} is full.`
  const ports = /host port\(s\) ([0-9, ]+) are already in use/i.exec(raw)
  if (ports) return `port ${ports[1]} is already in use on ${machine}. Close the program using it and try again.`
  // The machine answered, so it is not the machine that was too late: the slice was.
  if (/\blocal transport `[^`]*` failed:[\s\S]*\b(?:timed out|timeout)\b/i.test(raw)) return `it took too long on ${machine}.`
  return null
}

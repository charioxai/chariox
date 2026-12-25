// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The size limits of the kernel's own update (the Update button), read from the kernel source being
// released. A release that passes half of one fails its build, long before the button refuses it.
import { readFile } from "node:fs/promises"

const SOURCE = "apps/kernel/base/src/provider_updates/chariox.rs"
const NAMES = {
  manifestBytes: "MAX_MANIFEST_BYTES",
  archiveBytes: "MAX_ARCHIVE_BYTES",
  unpackedBytes: "MAX_UNPACKED_BYTES",
  files: "MAX_ARCHIVE_FILES",
}

export async function kernelUpdateLimits() {
  const source = await readFile(new URL(`../${SOURCE}`, import.meta.url), "utf8")
  return Object.fromEntries(Object.entries(NAMES).map(([key, name]) => {
    const value = new RegExp(`^const ${name}: \\w+ = ([\\d_]+(?: \\* [\\d_]+)*);$`, "m").exec(source)?.[1]
    if (!value) throw new Error(`${SOURCE} does not state ${name}`)
    return [key, value.replaceAll("_", "").split(" * ").reduce((product, factor) => product * Number(factor), 1)]
  }))
}

/** `sizes` has any of the keys of `kernelUpdateLimits`. */
export async function assertRoomInKernelUpdate(sizes) {
  const limits = await kernelUpdateLimits()
  for (const [key, size] of Object.entries(sizes)) {
    if (!(size <= limits[key] / 2)) {
      throw new Error(`the release has ${key} ${size}, more than half of the ${limits[key]} the kernel's Update button accepts (${NAMES[key]} in ${SOURCE}). Make the release smaller: a higher limit helps only people whose kernel already has it`)
    }
  }
}

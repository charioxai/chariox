// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const memory = (bytes: number) => bytes >= 1073741824 ? `${(bytes / 1073741824).toFixed(1)} GiB` : `${(bytes / 1048576).toFixed(1)} MiB`
export const capital = (word: string) => word[0]!.toUpperCase() + word.slice(1)

export { localTime as created } from "../local-time.js"

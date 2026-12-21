// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** A client capability; the platform supplies its implementation. */
export interface ClipboardPort { writeText(text: string): Promise<void> }

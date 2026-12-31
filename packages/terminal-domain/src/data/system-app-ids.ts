// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** System Apps shipped by Chariox that cannot be uninstalled and show no Delete/Uninstall action. */
export const SYSTEM_APP_IDS: ReadonlySet<string> = new Set([
  "com.chariox.mail",
  "com.chariox.calendar",
  "com.chariox.contacts",
  "com.chariox.phone",
  "com.chariox.camera",
  "com.chariox.files",
  "com.chariox.music",
])

export const isSystemAppId = (appId: string): boolean => SYSTEM_APP_IDS.has(appId)

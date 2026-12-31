// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings loads in its own lightweight deferred chunk so opening Settings on phone never waits on the full program-windows monolith.
export { loadSettingsPages, SettingsWindow } from "../settings-window.js"
export { accountRegistryFor, closeAccountRegistry } from "./account-registry.js"

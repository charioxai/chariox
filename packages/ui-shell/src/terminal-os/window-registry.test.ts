// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { resources } from "@chariox/terminal-domain"
import { projectEnvironmentResource } from "@chariox/terminal-domain/dist/environment/remembered-environment.js"
import { appDevModeResource, appInstallationsResource } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import { appAgentPermissionsResource } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { agentTextsSwitchResource, appAgentExceptionsResource } from "@chariox/terminal-domain/dist/data/app-agent-rules-resource.js"
import { appFolderGrantsResource } from "@chariox/terminal-domain/dist/data/app-folder-grants-resource.js"
import { filesFileResource, filesFolderResource, filesHomeResource, filesTransfersResource } from "@chariox/terminal-domain/dist/data/files-resources.js"
import { providerAccountCopiesResource, providerAccountRemovalsResource, providerAccountsResource, vaultEntriesResource, vaultStatusResource } from "@chariox/terminal-domain/dist/data/vault-and-accounts-resources.js"

import { windowRegistry, type WindowKey } from "./window-registry.js"

const keys = Object.keys(windowRegistry) as WindowKey[]
// Files, Vault, Accounts and Environment load with their windows, so they are not in the eager list.
const allResources = [...resources, appInstallationsResource, appDevModeResource, appFolderGrantsResource, appAgentPermissionsResource, agentTextsSwitchResource, appAgentExceptionsResource, filesFileResource, filesFolderResource, filesHomeResource, filesTransfersResource, vaultStatusResource, vaultEntriesResource, providerAccountsResource, providerAccountCopiesResource, providerAccountRemovalsResource, projectEnvironmentResource]

test("dp-S2 every resource is shown by a window that exists, and every window shows a resource or names the slice that brings its data", () => {
  for (const resource of allResources) for (const owner of resource.owners) assert.ok(keys.includes(owner as WindowKey), `${resource.name} names ${owner}, which is not a window`)
  for (const key of keys) {
    const owning = allResources.filter(resource => resource.owners.includes(key))
    assert.ok(owning.length > 0 || windowRegistry[key].pendingSlice !== undefined, `${key} owns no resource and names no slice`)
    assert.ok(owning.length === 0 || windowRegistry[key].pendingSlice === undefined, `${key} owns ${owning.map(resource => resource.name).join(", ")} yet is still pending`)
  }
})

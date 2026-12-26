// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import path from "node:path"
import test from "node:test"
import {
  OpenAccountsContext,
  OpenAppContext,
  OpenAssistantContext,
  OpenCallAgentRemedyContext,
  OpenContactsContext,
  OpenMachinesRowContext,
  OpenMessagesContext,
  OpenPhoneContext,
  OpenSoftwareUpdateContext,
} from "./open-surface-contexts.js"
import { PanePlaceContext } from "./pane-place-context.js"
import * as paneTurnInfo from "./pane-turn-info.js"
import * as usePanePlace from "./use-pane-place.js"

test("re-exported navigation and pane-place contexts keep object identity across modules", () => {
  assert.equal(paneTurnInfo.OpenAccountsContext, OpenAccountsContext)
  assert.equal(paneTurnInfo.OpenAppContext, OpenAppContext)
  assert.equal(paneTurnInfo.OpenAssistantContext, OpenAssistantContext)
  assert.equal(paneTurnInfo.OpenCallAgentRemedyContext, OpenCallAgentRemedyContext)
  assert.equal(paneTurnInfo.OpenContactsContext, OpenContactsContext)
  assert.equal(paneTurnInfo.OpenMachinesRowContext, OpenMachinesRowContext)
  assert.equal(paneTurnInfo.OpenMessagesContext, OpenMessagesContext)
  assert.equal(paneTurnInfo.OpenPhoneContext, OpenPhoneContext)
  assert.equal(paneTurnInfo.OpenSoftwareUpdateContext, OpenSoftwareUpdateContext)
  assert.equal(usePanePlace.PanePlaceContext, PanePlaceContext)
})

test("TerminalOs imports contexts without statically pulling pane-turn-info, pane-activity, or use-pane-scroll into the first load", () => {
  const indexSource = readFileSync(path.resolve(import.meta.dirname, "../../src/terminal-os/index.tsx"), "utf8")
  assert.doesNotMatch(indexSource, /from\s+["']\.\/pane-turn-info\.js["']/)
  assert.doesNotMatch(indexSource, /from\s+["']\.\/use-pane-place\.js["']/)
  assert.doesNotMatch(indexSource, /from\s+["']\.\/pane-activity\.js["']/)
  assert.doesNotMatch(indexSource, /from\s+["']\.\/use-pane-scroll\.js["']/)
})

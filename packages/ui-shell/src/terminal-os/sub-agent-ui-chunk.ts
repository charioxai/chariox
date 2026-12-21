// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Single deferred chunk for sub-agent UI (popup card body, inheritance tree, and styles).
// Kept free of UI imports so importing it from eager surfaces never splits extra shared chunks.
import { deferredChunk } from "./deferred-chunk.js"

export const subAgentUiChunk = deferredChunk("room.sub-agents.load", () => import("./sub-agent-ui.js"))
export const loadSubAgentUi = subAgentUiChunk.load

import assert from "node:assert/strict"
import test from "node:test"

import type { BackendProviderId, ProviderCatalog } from "./provider-catalog.js"
import type { SessionListEntry } from "./sessions.js"
import type { ThemeRegistry } from "./theme-registry.js"
import {
  createWaitingRoomReconcileController,
  type WaitingRoomProviderDefaults,
} from "./waiting-room-reconcile-controller.js"
import type { WaitingRoomStateUpdate } from "./waiting-room-controller.js"
import type {
  WaitingRoomRemoteState,
  WaitingRoomState,
} from "./waiting-room-types.js"

test("MP-08/MP-10 machine inventory updates reconcile the current waiting room without a draft", () => {
  for (const method of ["reconcile", "reconcileProjection"] as const) {
    const currentState = startState({ projectSelectionId: "existing:project-one" })
    const harness = createHarness({
      currentState,
      attached: true,
      update: {
        normalizedState: currentState,
        nextProvider: "opencode",
        nextModel: "gpt-5.4",
        nextEffort: "medium",
        shouldPersistProviderPreferences: false,
      },
      inspectNextState: (next) => assert.equal(next, currentState),
    })
    harness.controller[method]()
    assert.equal(harness.state.currentState, currentState)
  }
})

test("waiting room reconcile controller applies normalized state and refreshes detached UI", () => {
  const nextState = startState({ themeId: "dark" })
  const harness = createHarness({
    currentState: startState({ themeId: "dark" }),
    update: {
      normalizedState: nextState,
      nextProvider: "opencode",
      nextModel: "gpt-5.4",
      nextEffort: "medium",
      shouldPersistProviderPreferences: false,
    },
    attached: false,
  })

  const reconciled = harness.controller.reconcile(startState({ themeId: "dark" }))

  assert.equal(reconciled, nextState)
  assert.equal(harness.state.currentState, nextState)
  assert.deepEqual(harness.state.defaults, {
    provider: "opencode",
    model: "gpt-5.4",
    effort: "medium",
  })
  assert.deepEqual(harness.calls, [
    "setWaitingRoomState",
    "setProviderDefaults",
    "rebuildTranscript",
    "updateSessionChrome",
    "syncCommandCenter",
  ])
})

test("waiting room reconcile controller applies derived inventory through the projection setter", () => {
  const nextState = startState({
    modelId: "gpt-5.6-sol",
    projectSelectionId: "default",
  })
  const harness = createHarness({
    currentState: startState({
      modelId: "gpt-5.6-luna",
      projectSelectionId: "existing:project-one",
    }),
    update: {
      normalizedState: nextState,
      nextProvider: "codex",
      nextModel: "gpt-5.6-sol",
      nextEffort: "low",
      shouldPersistProviderPreferences: false,
    },
    attached: true,
  })

  harness.controller.reconcileProjection(harness.state.currentState)

  assert.equal(harness.state.currentState, nextState)
  assert.deepEqual(harness.calls, [
    "setProjectedWaitingRoomState",
    "setProviderDefaults",
    "updateSessionChrome",
    "syncCommandCenter",
  ])
})

test("waiting room reconcile controller applies and persists theme changes", () => {
  const harness = createHarness({
    currentState: startState({ themeId: "dark" }),
    update: {
      normalizedState: startState({ themeId: "light" }),
      nextProvider: "opencode",
      nextModel: "gpt-5.4",
      nextEffort: "medium",
      shouldPersistProviderPreferences: false,
    },
    appliedThemeId: "light-resolved",
    attached: true,
  })

  harness.controller.reconcile(startState({ themeId: "light" }))

  assert.deepEqual(harness.state.savedUiThemes, ["light-resolved"])
  assert.deepEqual(harness.state.mergedUiThemes, ["light-resolved"])
  assert.deepEqual(harness.calls, [
    "setWaitingRoomState",
    "setProviderDefaults",
    "applyTheme",
    "resetTranscriptSyntax",
    "bumpThemeRevision",
    "saveUiThemePreference",
    "mergeUiThemePreference",
    "applyResponseLayout",
    "renderCommandCenter",
    "updateSessionChrome",
    "syncCommandCenter",
  ])
})

test("waiting room reconcile controller persists provider defaults when policy requests it", () => {
  const harness = createHarness({
    currentState: startState({ themeId: "dark" }),
    update: {
      normalizedState: startState({ themeId: "dark" }),
      nextProvider: "codex",
      nextModel: "gpt-5.5",
      nextEffort: "high",
      shouldPersistProviderPreferences: true,
    },
    attached: true,
  })

  harness.controller.reconcile(startState({ themeId: "dark" }))

  assert.deepEqual(harness.state.savedProviderPreferences, [{
    provider: "codex",
    preferences: {
      model: "gpt-5.5",
      effort: "high",
    },
  }])
})

test("start screen reconcileProjection never overwrites saved provider preferences on disk", () => {
  const harness = createHarness({
    currentState: startState({ providerId: "", modelId: "default", effort: "" }),
    update: {
      normalizedState: startState({ providerId: "claude-p", modelId: "default", effort: "" }),
      nextProvider: "claude-p",
      nextModel: "default",
      nextEffort: "",
      shouldPersistProviderPreferences: true,
    },
    attached: false,
  })

  harness.controller.reconcileProjection(harness.state.currentState)

  assert.deepEqual(harness.state.savedProviderPreferences, [])
})

test("start screen reconcileProjection seeds saved provider preferences when initial provider resolves", () => {
  const observedNextStates: Array<ReturnType<typeof startState>> = []
  const currentState = startState({ providerId: "", modelId: "default", effort: "" })
  const harness = createHarness({
    currentState,
    update: {
      normalizedState: startState({ providerId: "claude-p", modelId: "claude/claude-opus-4-6", effort: "high" }),
      nextProvider: "claude-p",
      nextModel: "claude/claude-opus-4-6",
      nextEffort: "high",
      shouldPersistProviderPreferences: false,
    },
    attached: false,
    savedPreferencesByProvider: {
      "claude-p": { model: "claude/claude-opus-4-6", effort: "high" },
    },
    defaultResolvedProvider: "claude-p",
    inspectNextState: (next) => { observedNextStates.push(next) },
  })

  harness.controller.reconcileProjection(currentState)

  assert.equal(observedNextStates[0]?.modelId, "claude/claude-opus-4-6")
  assert.equal(observedNextStates[0]?.effort, "high")
  assert.deepEqual(harness.state.savedProviderPreferences, [])
})

function createHarness(options: {
  currentState: WaitingRoomState
  update: WaitingRoomStateUpdate
  attached: boolean
  appliedThemeId?: string
  inspectNextState?: (state: WaitingRoomState) => void
  savedPreferencesByProvider?: Record<string, { model?: string; effort?: string }>
  defaultResolvedProvider?: BackendProviderId
}) {
  const calls: string[] = []
  const state = {
    currentState: options.currentState,
    defaults: null as WaitingRoomProviderDefaults | null,
    savedUiThemes: [] as string[],
    mergedUiThemes: [] as string[],
    savedProviderPreferences: [] as Array<{
      provider: BackendProviderId
      preferences: { model: string; effort: string }
    }>,
  }
  const controller = createWaitingRoomReconcileController({
    getCurrentState: () => state.currentState,
    setWaitingRoomState: (nextState) => {
      calls.push("setWaitingRoomState")
      state.currentState = nextState
    },
    setProjectedWaitingRoomState: (nextState) => {
      calls.push("setProjectedWaitingRoomState")
      state.currentState = nextState
    },
    getSessions: () => [] as SessionListEntry[],
    getProviderCatalog: () => ({} as ProviderCatalog),
    getRemoteState: () => ({} as WaitingRoomRemoteState),
    getThemeRegistry: () => ({} as ThemeRegistry),
    getCurrentProvider: () => "opencode",
    getCurrentModel: () => "gpt-5.4",
    setProviderDefaults: (defaults) => {
      calls.push("setProviderDefaults")
      state.defaults = defaults
    },
    applyTheme: () => {
      calls.push("applyTheme")
      return options.appliedThemeId ?? options.update.normalizedState.themeId
    },
    resetTranscriptSyntax: () => {
      calls.push("resetTranscriptSyntax")
    },
    bumpThemeRevision: () => {
      calls.push("bumpThemeRevision")
    },
    saveUiThemePreference: (themeId) => {
      calls.push("saveUiThemePreference")
      state.savedUiThemes.push(themeId)
    },
    mergeUiThemePreference: (themeId) => {
      calls.push("mergeUiThemePreference")
      state.mergedUiThemes.push(themeId)
    },
    applyResponseLayout: () => {
      calls.push("applyResponseLayout")
    },
    renderCommandCenter: () => {
      calls.push("renderCommandCenter")
    },
    saveProviderPreferences: (provider, preferences) => {
      calls.push("saveProviderPreferences")
      state.savedProviderPreferences.push({ provider, preferences })
    },
    ...(options.savedPreferencesByProvider
      ? {
          getSavedProviderPreferences: (provider: BackendProviderId) => options.savedPreferencesByProvider?.[provider],
        }
      : {}),
    ...(options.defaultResolvedProvider
      ? {
          resolveDefaultProvider: () => options.defaultResolvedProvider!,
        }
      : {}),
    isAttached: () => options.attached,
    rebuildTranscript: () => {
      calls.push("rebuildTranscript")
    },
    updateSessionChrome: () => {
      calls.push("updateSessionChrome")
    },
    syncCommandCenter: () => {
      calls.push("syncCommandCenter")
    },
    deriveStateUpdate: ({ nextState }) => {
      assert.ok(nextState, "inventory reconciliation requires the current state")
      options.inspectNextState?.(nextState)
      return options.update
    },
  })
  return { calls, state, controller }
}

function startState(overrides: Partial<WaitingRoomState>): WaitingRoomState {
  return {
    focus: "new",
    sessionIndex: 0,
    providerId: "opencode",
    modelId: "gpt-5.4",
    effort: "medium",
    themeId: "dark",
    workspaceSelectionId: "current",
    worktreeSelectionId: "current",
    sliceSelectionId: "local",
    machineIndex: 0,
    remoteKernelIndex: 0,
    terminalIndex: 0,
    introStep: 0,
    keyState: { up: false, down: false, left: false, right: false },
    ...overrides,
  } as WaitingRoomState
}

for (const method of ["reconcile", "reconcileProjection"] as const) {
  test(`MP-08 / MP-10 / MP-11 machine inventory refresh ${method} uses current state without a launch override`, () => {
    const current = startState({ selectedMachineRef: "machine-local", selectedKernelRef: "kernel-local" })
    const harness = createHarness({ currentState: current, update: { normalizedState: current, nextProvider: "codex", nextModel: "gpt-6.1-sol", nextEffort: "high", shouldPersistProviderPreferences: false }, attached: true })
    // The real derivation consumes nextState before applying an inventory patch.
    const derive = harness.controller[method]
    const state = derive()
    assert.equal(state, current)
  })
}

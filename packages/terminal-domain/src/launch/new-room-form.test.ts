// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import type { KernelLaunch } from "../navigator/launch-store.js"
import { providerAccountOptionLabel, providerAccountStatusLabel, providerAccountWarning } from "./account-options.js"
import { resolveNewRoom, type NewRoomPicks } from "./new-room-form.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()

const model = (id: string, variants: string[] = []) => [id, { id, name: id, status: "active", variants: Object.fromEntries(variants.map(variant => [variant, {}])) }] as const
const account = (provider: string, profile_id: string, label: string, is_default: boolean, auth_state: "authenticated" | "not_configured") => ({ owner_user_id: "u", provider, profile_id, label, origin: "default" as const, is_default, auth_state })
const launch: KernelLaunch = {
  target: { workspace_id: "w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
  defaults: { provider: null, model: null, effort: null },
  catalog: {
    catalog: { all: [{ id: "codex", name: "Codex", models: Object.fromEntries([model("luna", ["low", "high"])]) }, { id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) }], default: { codex: "luna", "claude-p": "claude-haiku-5-5" }, connected: ["codex", "claude-p"] },
    accounts: [account("codex", "c1", "codex-1", true, "not_configured"), account("claude", "cl1", "claude-1", true, "authenticated")],
    revisions: null,
  },
  projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "w1", status: "active" }, { id: "p2", name: "Old", kind: "named", status: "archived" }],
  worktrees: { workspaceId: "w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
}
const resolve = (overrides: Partial<KernelLaunch> = {}, picks: NewRoomPicks = {}) => resolveNewRoom({ kernelId: "k1" as KernelId, kernelName: "studio", launch: { ...launch, ...overrides }, alias: " A ", picks, now: 0 })
const row = (form: ReturnType<typeof resolve>, key: string) => form.rows.find(item => item.key === key)!

test("UX-NEW-ROOM-FIELDS with no configured provider the first signed-in provider is offered, as in the classic dialog", () => {
  const form = resolve()
  assert.equal(row(form, "provider").value, "claude-p")
  assert.deepEqual([row(form, "account").display, row(form, "model").display], ["claude-1", "claude-haiku-5-5"])
})

test("UX-NEW-ROOM-FIELDS a signed-out account is listed with its status and does not stop Create, as in the classic dialog", () => {
  const form = resolve({ defaults: { provider: "codex", model: null, effort: null } })
  assert.equal(row(form, "account").options[0]?.label, "codex-1 · sign in")
  assert.equal(form.create.ready, true)
})

test("UX-NEW-ROOM-FIELDS Project lists active Projects only and Create sends what the rows show", () => {
  const form = resolve({ defaults: { provider: "codex", model: "luna", effort: "low" } }, { project: "new", projectName: "Release", mode: "plan", permission: "required" })
  assert.deepEqual(row(form, "project").options.map(option => option.label), ["Auto (Main)", "Main", "New"])
  assert.deepEqual(form.create, { ready: true, projectName: "Release", options: { alias: "A", agentName: "", provider: "codex", model: "luna", effort: "low", accountProfile: "c1", mode: "plan", permission: "required", project: { kind: "new", name: "Release" }, workspaceId: "w1", worktree: { kind: "existing", path: "/w1" } } })
})

test("UX-NEW-ROOM-FIELDS rows are placeholders only for what is not known yet, and Create says what it waits for", () => {
  const form = resolve({ catalog: null, projects: null, worktrees: null })
  assert.deepEqual(form.rows.filter(item => item.display === null && item.key !== "alias").map(item => item.key), ["project", "provider", "account", "model", "variant", "workspace"], "the worktree the Room list names is known, so it is not a placeholder")
  assert.deepEqual(form.create, { ready: false, reason: "Connecting to studio…" })
})

test("UX-NEW-ROOM-FIELDS a repository without commits offers no worktree choice", () => {
  const form = resolve({ target: { ...launch.target, repository_state: "unborn" } })
  assert.equal(row(form, "worktree").display, "No commits yet")
  assert.equal(row(form, "worktree").options.length, 0)
  assert.deepEqual(form.create.ready && form.create.options.worktree, { kind: "existing", path: "/w1" }, "the Room starts in the workspace itself")
})

test("UX-NEW-ROOM-FIELDS a kernel that reports no accounts with its catalog starts the Room on its default account", () => {
  const form = resolve({ defaults: { provider: "codex", model: null, effort: null }, catalog: { ...launch.catalog!, accounts: null } })
  assert.equal(row(form, "account").display, "Default")
  assert.equal(form.create.ready && form.create.options.accountProfile, "default")
})

test("UX-NEW-ROOM-FIELDS a provider with no account on the kernel does not start a Room, as in the classic dialog", () => {
  const form = resolve({ defaults: { provider: "codex", model: null, effort: null }, catalog: { ...launch.catalog!, accounts: [] } })
  assert.deepEqual(form.create, { ready: false, reason: "Codex has no account on this machine. Sign in to it there first" })
})

test("UX-NEW-ROOM-CREATE the Project's name is known to the new Room's window when the popup showed it", () => {
  const withProject = (project: string) => resolve({ defaults: { provider: "codex", model: null, effort: null } }, { project })
  assert.equal(withProject("default").create.ready && (withProject("default").create as { projectName: string | null }).projectName, "Main")
  assert.equal((withProject("existing:p1").create as { projectName: string | null }).projectName, "Main")
})


test("UX-NEW-ROOM-FIELDS discontinued Live Sync is absent", () => {
  assert.equal(resolve().rows.some(row => String(row.key) === "liveSync"), false)
})

test("UX-NEW-ROOM-PROJECT New requires a name and carries it into creation", () => {
  const picks = { project: "new", projectName: " Release " }
  const form = resolve({}, picks)
  assert.ok(form.create.ready)
  assert.equal(form.create.projectName, "Release")
  assert.deepEqual(form.create.options.project, { kind: "new", name: "Release" })
  const blank = { ...picks, projectName: " " }
  assert.deepEqual(resolve({}, blank).create, { ready: false, reason: "Name the new Project" })
})

test("UX-NEW-ROOM-WORKSPACE a typed directory replaces the launch workspace and worktree", () => {
  const picks = { project: "default", workspace: "/work/new-directory" }
  const form = resolve({}, picks)
  assert.ok(form.create.ready)
  assert.equal(row(form, "workspace").display, "/work/new-directory")
  assert.equal(form.create.options.workspaceId, "/work/new-directory")
  assert.deepEqual(form.create.options.worktree, { kind: "existing", path: "/work/new-directory" })
  assert.equal((form.create.options as { workspaceDirectory?: string }).workspaceDirectory, "/work/new-directory")
})

test("UX-NEW-ROOM-WORKSPACE Auto Project follows the chosen workspace rather than the launch workspace", () => {
  const form = resolve({}, { workspace: "/work/new-directory" })
  assert.equal(row(form, "project").display, "Auto (new project)")
  assert.ok(form.create.ready)
  assert.equal(form.create.projectName, null)
})

// tracker#387: the phone's "Ask an assistant…" send makes the default Assistant with this form's provider. A catalog reply that
// left out the signed-in Antigravity made it fall back to Claude's signed-out claude-1 with Create ready; the kernel then refused the prompt.
test("tracker#387 a reply that omits the signed-in provider never readies Create on a signed-out account nobody chose", () => {
  const drillAccounts = [account("claude", "claude-1", "claude-1", true, "not_configured"), account("antigravity", "copy-8f89775e", "Copied account 8f89775e", true, "authenticated")]
  const drillCatalog = (connected: string[]) => ({
    all: [
      { id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) },
      { id: "claude-headless", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) },
      ...connected.includes("antigravity") ? [{ id: "antigravity", name: "Antigravity", models: Object.fromEntries([model("gemini-4-neon", ["low"])]) }] : [],
    ],
    default: { "claude-p": "claude-haiku-5-5", antigravity: "gemini-4-neon" },
    connected,
  })
  const drill = (connected: string[], picks: NewRoomPicks = {}) => resolve({ catalog: { catalog: drillCatalog(connected), accounts: drillAccounts, revisions: null } }, picks)

  const listed = drill(["antigravity", "claude-headless", "claude-p"])
  assert.deepEqual([row(listed, "provider").value, row(listed, "account").value, listed.create.ready], ["antigravity", "copy-8f89775e", true])

  const omitted = drill(["claude-headless", "claude-p"])
  assert.deepEqual(omitted.create, { ready: false, reason: "claude-1 needs sign-in. Sign in through Accounts." })

  const pickedClaude = drill(["claude-headless", "claude-p"], { provider: "claude-p" })
  assert.equal(pickedClaude.create.ready, true, "a person who picks the signed-out provider still may")
})

test("UX-NEW-ROOM-FIELDS a kernel with no signed-in provider shows what is missing in its rows, never a loading placeholder, and Create stays waiting", () => {
  const form = resolve({ catalog: { ...launch.catalog!, catalog: { ...launch.catalog!.catalog, all: [], default: {}, connected: [] }, accounts: [] } })
  assert.deepEqual(["provider", "account", "model", "variant"].map(key => row(form, key).display), ["No provider", "No accounts", "No model", "None"])
  assert.deepEqual(form.rows.filter(item => item.display === null && item.key !== "alias").map(item => item.key), [], "nothing is left loading")
  assert.deepEqual(form.create, { ready: false, reason: "No provider is signed in on this machine" })
})

// The owner's kernel after a stall: the catalog had been read but the defaults had not (the kernel was still not answering them),
// and the Prompt bar settled on "No provider", "No accounts", a blank Model and "default" Variant for good.
test("UX-NEW-ROOM-FIELDS a kernel that has not yet said what its defaults are is a placeholder, not a kernel with no provider", () => {
  const form = resolve({ defaults: null, catalog: { ...launch.catalog!, accounts: null } })
  assert.deepEqual(["provider", "account", "model", "variant"].map(key => row(form, key).display), [null, null, null, null], "nothing says the kernel has no provider yet")
  assert.equal(form.create.ready, false)
})

test("UX-NEW-ROOM-FIELDS a provider that offers no model shows No model, not a blank row", () => {
  const form = resolve({ defaults: { provider: "codex", model: null, effort: null }, catalog: { ...launch.catalog!, catalog: { ...launch.catalog!.catalog, all: [{ id: "codex", name: "Codex", models: {} }] } } })
  assert.equal(row(form, "provider").display, "Codex")
  assert.equal(row(form, "model").display, "No model")
  assert.equal(form.create.ready, false)
})

test("the Room name row shows Auto with the name the kernel will give, and the Agent name row starts at agent-1", () => {
  const form = (overrides: { alias?: string; agentName?: string; autoAlias?: string | null }) => resolveNewRoom({ kernelId: "k1" as KernelId, kernelName: "studio", launch, alias: "", picks: {}, now: 0, ...overrides })
  assert.deepEqual([row(form({}), "alias").label, row(form({}), "alias").display], ["Room name", "Auto"])
  assert.equal(row(form({ autoAlias: "w1-2" }), "alias").display, "Auto (w1-2)")
  assert.equal(row(form({ alias: " Release ", autoAlias: "w1-2" }), "alias").display, "Release")
  assert.deepEqual([row(form({}), "agentName").label, row(form({}), "agentName").display], ["Agent name", "agent-1"])
  const named = form({ agentName: " reviewer " })
  assert.equal(row(named, "agentName").display, "reviewer")
  assert.equal(named.create.ready && named.create.options.agentName, "reviewer")
})

const withTrees = (list: { path: string; branch: string | null; label: string | null; current: boolean }[]) => ({ worktrees: { workspaceId: "w1", list, empty: false } })
const createdOptions = (form: ReturnType<typeof resolve>) => { assert.ok(form.create.ready, "Create is ready"); return form.create.options }

test("the worktree row offers the current checkout with its branch next to the other worktrees and a new one", () => {
  const form = resolve(withTrees([{ path: "/w1", branch: "main", label: null, current: true }, { path: "/w1-feature", branch: "feature", label: null, current: false }]))
  assert.deepEqual(row(form, "worktree").options.map(option => option.label), ["Current checkout (main)", "w1-feature / feature", "Create new worktree"])
  assert.equal(row(form, "worktree").display, "Current checkout (main)")
  const detached = resolve(withTrees([{ path: "/w1", branch: null, label: null, current: true }]))
  assert.equal(row(detached, "worktree").display, "Current checkout (detached)")
})

test("a new worktree is created from the current checkout by the kernel's Room setup", () => {
  const form = resolve(withTrees([{ path: "/w1", branch: "main", label: null, current: true }]), { worktree: "create-new-worktree" })
  assert.deepEqual(createdOptions(form).worktree, { kind: "create", from: "/w1" })
})

test("a folder without Git offers Initialize Git only when the machine has git", () => {
  const folder = { ...launch.target, repository_state: "not-repository" as const }
  const without = resolve({ target: folder, worktrees: null })
  assert.equal(row(without, "worktree").options.length, 0)
  assert.equal(row(without, "worktree").display, "Not a repository")
  const withGit = resolve({ target: { ...folder, git_available: true }, worktrees: null })
  assert.deepEqual(row(withGit, "worktree").options.map(option => option.label), ["Not a repository", "Initialize Git"])
  assert.equal(createdOptions(withGit).initGit, undefined)
  const init = resolve({ target: { ...folder, git_available: true }, worktrees: null }, { worktree: "init-git" })
  assert.equal(row(init, "worktree").display, "Initialize Git")
  assert.equal(createdOptions(init).initGit, true)
  assert.deepEqual(createdOptions(init).worktree, { kind: "existing", path: "/w1" }, "the Room starts in the folder itself")
})

test("an empty folder offers one checkbox to initialize it as a private repository; no folder with files or a repository does", () => {
  const folder = { ...launch.target, repository_state: "not-repository" as const, git_available: true }
  const emptyFolder = { workspaceId: "w1", list: [], empty: true }
  const ticked = resolve({ target: folder, worktrees: emptyFolder }, { publish: true })
  const checkbox = row(resolve({ target: folder, worktrees: emptyFolder }), "publish")
  assert.deepEqual([checkbox.label, checkbox.checked, checkbox.options.length], ["Initialize as a private repository", false, 0])
  assert.equal(createdOptions(resolve({ target: folder, worktrees: emptyFolder })).publish, undefined, "unchecked creates the Room as today")
  assert.deepEqual([row(ticked, "publish").checked, createdOptions(ticked).publish, createdOptions(ticked).initGit], [true, true, true], "checked initializes Git and publishes")
  assert.equal(resolve().rows.some(item => item.key === "publish"), false, "a repository is not offered")
  assert.equal(resolve({ target: folder, worktrees: { ...emptyFolder, empty: false } }).rows.some(item => item.key === "publish"), false, "a folder with files is not offered")
  assert.equal(resolve({ target: { ...folder, git_available: false }, worktrees: emptyFolder }).rows.some(item => item.key === "publish"), false, "no git on the machine")
  const stale = resolve({ target: folder, worktrees: { ...emptyFolder, empty: false } }, { publish: true })
  assert.deepEqual([createdOptions(stale).publish, createdOptions(stale).initGit], [undefined, undefined], "a tick for a folder that is no longer empty is not sent")
})

test("a selected Project's folder decides Git and the initialize checkbox, not the launch target's folder", () => {
  const repository = { ...launch.target, repository_state: "ready" as const, git_available: true }
  const other = { id: "p3", name: "Notes", kind: "named", status: "active", workspace_id: "/notes" }
  const withProject = (worktrees: readonly { path: string; branch: string | null; label: string | null; current: boolean }[]) =>
    resolve({ target: repository, projects: [...(launch.projects ?? []), other], worktrees: { workspaceId: "/notes", list: worktrees, empty: false } }, { project: "existing:p3" })
  const plain = withProject([])
  assert.equal(plain.rows.some(item => item.key === "publish"), false, "the Project's folder holds files")
  assert.deepEqual(row(plain, "worktree").options.map(option => option.label), ["Not a repository", "Initialize Git"])
  const repo = withProject([{ path: "/notes", branch: "main", label: null, current: true }])
  assert.equal(repo.rows.some(item => item.key === "publish"), false, "the Project's folder is a repository")
  assert.deepEqual(row(repo, "worktree").options.map(option => option.label), ["Current checkout (main)", "Create new worktree"])
  assert.equal(createdOptions(repo).workspaceId, "/notes")
})

const claudeLaunch = (defaults: KernelLaunch["defaults"]): Partial<KernelLaunch> => {
  const claude = { ...launch.catalog!.catalog.all.find(item => item.id === "claude-p")!, models: Object.fromEntries([model("claude-opus-5-5", ["high"]), model("claude-sonnet-5-5", ["low", "medium", "high"])]) }
  return { defaults, catalog: { ...launch.catalog!, catalog: { ...launch.catalog!.catalog, all: [launch.catalog!.catalog.all[0]!, claude] } } }
}
const agentOf = (form: ReturnType<typeof resolve>) => {
  assert.equal(form.create.ready, true)
  const { provider, model, effort, followsKernelDefault } = (form.create as Extract<typeof form.create, { ready: true }>).options
  return { provider, model, effort, followsKernelDefault }
}

test("UX-NEW-ROOM-DEFAULTS a kernel default stored as claude preselects Claude with its model and effort, and Create leaves the default to the kernel", () => {
  assert.deepEqual(agentOf(resolve(claudeLaunch({ provider: "claude", model: "claude-sonnet-5-5", effort: "medium" }))), { provider: "claude-p", model: "claude-sonnet-5-5", effort: "medium", followsKernelDefault: true })
})

test("UX-NEW-ROOM-DEFAULTS a pick the person made is sent with the Room, so Create does not follow the kernel default", () => {
  assert.deepEqual(agentOf(resolve(claudeLaunch({ provider: "claude", model: "claude-sonnet-5-5", effort: "medium" }), { variant: "high" })), { provider: "claude-p", model: "claude-sonnet-5-5", effort: "high", followsKernelDefault: undefined })
})

test("UX-NEW-ROOM-DEFAULTS a kernel with no default provider gets the form's first resolution as its default", () => {
  assert.equal(agentOf(resolve(claudeLaunch({ provider: null, model: null, effort: null }))).followsKernelDefault, undefined)
})

test("UX-NEW-ROOM-DEFAULTS a default stored as a rolling alias or a provider-qualified name stays the kernel's to keep", () => {
  for (const stored of ["sonnet", "claude-p/sonnet", "claude-p/claude-sonnet-5-5"]) {
    const form = resolve(claudeLaunch({ provider: "claude", model: stored, effort: "medium" }))
    assert.deepEqual(agentOf(form), { provider: "claude-p", model: "claude-sonnet-5-5", effort: "medium", followsKernelDefault: true }, stored)
  }
  assert.equal(agentOf(resolve(claudeLaunch({ provider: "claude", model: "no-such-model", effort: "medium" }))).followsKernelDefault, undefined, "a stored model the catalog does not name is replaced by what the form shows")
})

test("Row 313: a free OpenCode model with no signed-in account says it is free and needs no sign-in, while paid and signed-in accounts keep their labels", () => {
  const openCodeCatalog = {
    all: [
      {
        id: "opencode",
        name: "OpenCode Zen",
        models: Object.fromEntries([
          model("big-pickle"),
          model("deepseek-v4.1-flash-free"),
          model("gpt-5-nano"),
          model("gpt-5.4"),
        ]),
      },
      {
        id: "opencode-go",
        name: "OpenCode Go",
        models: Object.fromEntries([model("deepseek-v4.1-flash")]),
      },
    ],
    default: { opencode: "big-pickle" },
    connected: ["opencode", "opencode-go"],
  }
  const signedOutDefault = account("opencode", "opencode-1", "OpenCode Zen", true, "not_configured")
  const freshLaunch: Partial<KernelLaunch> = {
    defaults: { provider: null, model: null, effort: null },
    catalog: { catalog: openCodeCatalog, accounts: [signedOutDefault], revisions: null },
  }

  for (const freeModel of ["opencode/big-pickle", "opencode/deepseek-v4.1-flash-free", "opencode/gpt-5-nano"]) {
    const form = resolve(freshLaunch, { model: freeModel })
    assert.equal(row(form, "account").display, "Free model · no sign-in needed", freeModel)
    assert.deepEqual(row(form, "account").options, [{ value: "opencode-1", label: "Free model · no sign-in needed" }], freeModel)
    assert.equal(form.create.ready, true, freeModel)
    assert.equal(providerAccountStatusLabel(signedOutDefault, 0, freeModel), null, freeModel)
  }

  const paidZen = resolve(freshLaunch, { model: "opencode/gpt-5.4" })
  assert.equal(row(paidZen, "account").display, "OpenCode Zen · sign in")
  assert.equal(providerAccountStatusLabel(signedOutDefault, 0, "opencode/gpt-5.4"), "sign in")

  const paidGo = resolve(freshLaunch, { model: "opencode-go/deepseek-v4.1-flash" })
  assert.equal(row(paidGo, "account").display, "OpenCode Zen · OpenCode Go · sign in")
  assert.equal(providerAccountStatusLabel(signedOutDefault, 0, "opencode-go/deepseek-v4.1-flash"), "sign in")

  const noAccountLaunch: Partial<KernelLaunch> = {
    defaults: { provider: null, model: null, effort: null },
    catalog: { catalog: openCodeCatalog, accounts: [], revisions: null },
  }
  const freeNoAccount = resolve(noAccountLaunch, { model: "opencode/big-pickle" })
  assert.equal(row(freeNoAccount, "account").display, "Free model · no sign-in needed")
  assert.equal(freeNoAccount.create.ready, true)
  const paidNoAccount = resolve(noAccountLaunch, { model: "opencode/gpt-5.4" })
  assert.equal(row(paidNoAccount, "account").display, "No accounts")
  assert.equal(paidNoAccount.create.ready, false)

  const signedInZen = account("opencode", "zen-1", "Personal", true, "authenticated")
  const signedInForm = resolve({ ...freshLaunch, catalog: { catalog: openCodeCatalog, accounts: [signedInZen], revisions: null } }, { model: "opencode/big-pickle" })
  assert.equal(row(signedInForm, "account").display, "Personal · OpenCode Zen")

  const goOnlyProfile = {
    ...account("opencode", "go-1", "Go Account", true, "authenticated"),
    services: [{ service_id: "opencode-go", label: "OpenCode Go", auth_state: "authenticated" as const, credential_type: "api_key" as const }],
  }
  assert.equal(providerAccountOptionLabel(goOnlyProfile, 0, "opencode-go/deepseek-v4.1-flash"), "Go Account · OpenCode Go")
  assert.equal(providerAccountOptionLabel(goOnlyProfile, 0, "opencode/big-pickle"), "Free model · no sign-in needed")

  const expiredZen = { ...signedOutDefault, auth_state: "expired" as const }
  assert.equal(providerAccountOptionLabel(expiredZen, 0, "opencode/big-pickle"), "OpenCode Zen · sign in again")

  // providerAccountWarning: free OpenCode model needs no default profile, but still warns for an explicit nonexistent profile ID.
  assert.equal(providerAccountWarning("opencode", [], undefined, null, "opencode/big-pickle"), null)
  assert.equal(providerAccountWarning("opencode", [], "default", null, "opencode/big-pickle"), null)
  assert.match(
    providerAccountWarning("opencode", [], "removed-profile", null, "opencode/big-pickle") ?? "",
    /removed-profile is not available on this machine/,
  )
  assert.match(
    providerAccountWarning("opencode", [signedInZen], "removed-profile", null, "opencode/big-pickle") ?? "",
    /removed-profile is not available on this machine/,
  )
  assert.match(
    providerAccountWarning("opencode", [], "default", null, "opencode/gpt-5.4") ?? "",
    /default is not available on this machine/,
  )
})

test("Row 2580: with no signed-in provider, free OpenCode models are chosen over signed-out Claude and ready to start", () => {
  const mixedCatalog = {
    all: [
      { id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) },
      {
        id: "opencode",
        name: "OpenCode Zen",
        models: Object.fromEntries([model("gpt-5.4"), model("deepseek-v4.1-flash-free")]),
      },
    ],
    default: { "claude-p": "claude-haiku-5-5", opencode: "gpt-5.4" },
    connected: ["claude-p", "opencode"],
  }
  const mixedAccounts = [
    account("claude", "claude-1", "claude-1", true, "not_configured"),
    account("opencode", "opencode-1", "opencode-1", true, "not_configured"),
  ]
  const form = resolve({
    defaults: { provider: null, model: null, effort: null },
    catalog: { catalog: mixedCatalog, accounts: mixedAccounts, revisions: null },
  })
  assert.equal(row(form, "provider").value, "opencode")
  assert.equal(row(form, "model").value, "opencode/deepseek-v4.1-flash-free")
  assert.equal(row(form, "account").display, "Free model · no sign-in needed")
  assert.equal(form.create.ready, true)
})

test("Row 2977: without a slice choice, slicesUnavailableReason hides slice options and keeps plain Room creation ready", () => {
  const reason = "This machine cannot run slices: its Chariox release has no slice service."
  const baseLaunch = {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" as const },
    defaults: { provider: "claude-p", model: null, effort: null },
    catalog: {
      catalog: {
        all: [{ id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) }],
        default: { "claude-p": "claude-haiku-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
      revisions: null,
    },
    projects: [{ id: "p1", name: "Main", kind: "default" as const, workspace_id: "/w1", status: "active" as const }],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
  }
  for (const picks of [{}, { slice: "off" }]) {
    const form = resolveNewRoom({
      kernelId: "k1" as KernelId,
      kernelName: "boat-s",
      launch: baseLaunch,
      alias: "",
      picks,
      slices: [],
      slicesUnavailableReason: reason,
      now: 1,
    })
    const sliceRow = row(form, "slice")
    assert.equal(sliceRow.display, "Unavailable")
    assert.deepEqual(sliceRow.options, [])
    assert.equal(sliceRow.detail, reason)
    assert.equal(form.create.ready, true)
    if (form.create.ready) assert.equal(form.create.options.slice, undefined)
  }
})

test("Row 2977: when a slice was explicitly chosen, a late slicesUnavailableReason keeps that choice and blocks Create until the person picks Off", () => {
  const reason = "This machine cannot run slices: its Chariox release has no slice service."
  const baseLaunch = {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" as const },
    defaults: { provider: "claude-p", model: null, effort: null },
    catalog: {
      catalog: {
        all: [{ id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) }],
        default: { "claude-p": "claude-haiku-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
      revisions: null,
    },
    projects: [{ id: "p1", name: "Main", kind: "default" as const, workspace_id: "/w1", status: "active" as const }],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
  }
  for (const [slice, expectedDisplay] of [
    ["new-headless", "New headless"],
    ["new-headed", "New headed"],
    ["existing:s1", "Selected slice"],
  ] as const) {
    const form = resolveNewRoom({
      kernelId: "k1" as KernelId,
      kernelName: "boat-s",
      launch: baseLaunch,
      alias: "",
      picks: { slice },
      slices: [],
      slicesUnavailableReason: reason,
      now: 1,
    })
    const sliceRow = row(form, "slice")
    assert.equal(sliceRow.value, slice, "explicit slice pick must not be silently turned off")
    assert.equal(sliceRow.display, expectedDisplay)
    assert.deepEqual(sliceRow.options, [{ value: "off", label: "Off" }])
    assert.equal(form.create.ready, false, "Create Room must stay blocked while an unavailable slice is selected")
    if (!form.create.ready) assert.equal(form.create.reason, reason)
  }
})

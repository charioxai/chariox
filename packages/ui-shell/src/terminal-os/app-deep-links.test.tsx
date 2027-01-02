// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3316: conversation links open the matching connected App (starting with GitHub pull requests),
// interpolating title templates, scoping strictly to the viewer's own online connected machines,
// preserving direct browser escape hatches, and giving agents the same read-only navigation path.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { type ClientStorage, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import {
  matchAppDeepLink,
  resolveAppDeepLinkOpen,
  type AppLinkDescriptor,
  type AppNavigationRequest,
  type MatchedAppDeepLink,
} from "./app-deep-links.js"
import { AppDeepLinkChip, createDesktopAppLinkRenderer } from "./app-deep-links-ui.js"
import { notifyAppAccountsChanged, useAppLinkReadiness } from "./data/use-app-link-readiness.js"
import { PaneMarkdown } from "./pane-content.js"
import { PaneAppLinkContext, PaneMentionContext } from "./pane-references.js"
import { runShellUiAction, type ShellUiContext } from "./ui-actions/shell-ui-actions.js"

const githubLinks = [
  {
    route: "/pull/{owner}/{repo}/{number}",
    external: "https://github.com/{owner}/{repo}/pull/{number}",
    title: "{repo} #{number}",
  },
] as const

const makeApp = (overrides: Partial<AppLinkDescriptor> & { readonly kernelId: string; readonly installationId: string }): AppLinkDescriptor & { readonly kernelId: KernelId } => ({
  appId: "com.chariox.github",
  name: "GitHub",
  icon: null,
  windowMode: "single",
  channel: "release",
  online: true,
  shared: false,
  linksReady: true,
  links: githubLinks,
  ...overrides,
  kernelId: overrides.kernelId as KernelId,
})

test("row 3316: interpolates {param} placeholders in link titles and falls back cleanly on missing keys", () => {
  const apps = [makeApp({ kernelId: "k-home", installationId: "inst-gh" })]

  const fromHttps = matchAppDeepLink("https://github.com/charioxai/chariox/pull/5071", apps, { kernelId: "k-home" })
  assert.ok(fromHttps)
  assert.equal(fromHttps.title, "chariox #5071")
  assert.equal(fromHttps.route, "/pull/charioxai/chariox/5071")
  assert.deepEqual(fromHttps.params, { owner: "charioxai", repo: "chariox", number: "5071" })

  const fromAppUri = matchAppDeepLink("chariox-app://com.chariox.github/pull/charioxai/chariox/5071", apps, { kernelId: "k-home" })
  assert.ok(fromAppUri)
  assert.equal(fromAppUri.title, "chariox #5071")

  const legacyTemplate = [makeApp({
    kernelId: "k-home",
    installationId: "inst-gh",
    links: [{ route: "/pull/{owner}/{repo}/{number}", external: "https://github.com/{owner}/{repo}/pull/{number}", title: "PR #{number}" }],
  })]
  assert.equal(matchAppDeepLink("https://github.com/charioxai/chariox/pull/5071", legacyTemplate, { kernelId: "k-home" })?.title, "PR #5071")

  const missingPlaceholder = [makeApp({
    kernelId: "k-home",
    installationId: "inst-gh",
    links: [{ route: "/pull/{owner}/{repo}/{number}", external: "https://github.com/{owner}/{repo}/pull/{number}", title: "{repo} #{missing}" }],
  })]
  assert.equal(
    matchAppDeepLink("https://github.com/charioxai/chariox/pull/5071", missingPlaceholder, { kernelId: "k-home" })?.title,
    "GitHub · pull/charioxai/chariox/5071",
  )
})

test("row 3316: deterministic own-machine preference, offline/unconnected fallback, and strict exclusion of shared machines", () => {
  const url = "https://github.com/charioxai/chariox/pull/5071"
  const devSameRoom = makeApp({ kernelId: "k-a", installationId: "inst-a-dev", channel: "dev", devRoomId: "room-1" })
  const devOtherRoom = makeApp({ kernelId: "k-a", installationId: "inst-a-other-dev", channel: "dev", devRoomId: "room-2" })
  const releaseA = makeApp({ kernelId: "k-a", installationId: "inst-a-rel" })
  const releaseB = makeApp({ kernelId: "k-b", installationId: "inst-b-rel" })
  const releaseC = makeApp({ kernelId: "k-c", installationId: "inst-c-rel" })
  const sharedHost = makeApp({ kernelId: "k-shared", installationId: "inst-shared", shared: true })

  // 1) Same machine's matching Room dev wins over same-machine release and other machines.
  assert.equal(
    matchAppDeepLink(url, [releaseB, devOtherRoom, releaseA, devSameRoom], { kernelId: "k-a", roomId: "room-1", selectedKernelId: "k-b" })?.installationId,
    "inst-a-dev",
  )
  // 2) Same machine's release wins over selected and other own machines (never another Room's dev).
  assert.equal(
    matchAppDeepLink(url, [releaseB, devOtherRoom, releaseA], { kernelId: "k-a", roomId: "room-1", selectedKernelId: "k-b" })?.installationId,
    "inst-a-rel",
  )
  // 3) Offline originating machine falls through to selected own online machine, then remaining own online machines in stable order.
  const offlineA = makeApp({ kernelId: "k-a", installationId: "inst-a-rel", online: false })
  assert.equal(
    matchAppDeepLink(url, [offlineA, releaseC, releaseB], { kernelId: "k-a", selectedKernelId: "k-b" })?.installationId,
    "inst-b-rel",
  )
  const offlineB = makeApp({ kernelId: "k-b", installationId: "inst-b-rel", online: false })
  assert.equal(
    matchAppDeepLink(url, [offlineA, offlineB, releaseC], { kernelId: "k-a", selectedKernelId: "k-b" })?.installationId,
    "inst-c-rel",
  )
  // 4) Unconnected originating machine falls through to connected own online machine; if none is connected, returns null (Browser).
  const unconnectedA = makeApp({ kernelId: "k-a", installationId: "inst-a-rel", linksReady: false })
  assert.equal(
    matchAppDeepLink(url, [unconnectedA, releaseB], { kernelId: "k-a" })?.installationId,
    "inst-b-rel",
  )
  assert.equal(
    matchAppDeepLink(url, [unconnectedA], { kernelId: "k-a" }),
    null,
  )
  // 5) Shared/guest Room NEVER uses the host's machine: falls through to viewer's own online connected machine, or null (Browser).
  const fromShared = matchAppDeepLink(url, [sharedHost, releaseB], { kernelId: "k-shared", roomId: "room-guest" })
  assert.equal(fromShared?.kernelId, "k-b")
  assert.equal(fromShared?.installationId, "inst-b-rel")
  assert.equal(
    matchAppDeepLink(url, [sharedHost], { kernelId: "k-shared", roomId: "room-guest" }),
    null,
  )
  // 6) resolveAppDeepLinkOpen honors cross-machine match.kernelId and never opens shared or offline targets.
  const resolved = resolveAppDeepLinkOpen([sharedHost, releaseB], fromShared!, { kernelId: "k-shared", roomId: "room-guest" })
  assert.equal(resolved?.target.kernelId, "k-b")
  assert.equal(resolved?.target.installationId, "inst-b-rel")
  assert.equal(
    resolveAppDeepLinkOpen([sharedHost], { ...fromShared!, kernelId: "k-shared", installationId: "inst-shared" }, { kernelId: "k-shared" }),
    null,
  )
  // 7) Stable across repeated calls (no jumping).
  for (let i = 0; i < 5; i += 1) {
    assert.equal(
      matchAppDeepLink(url, [releaseC, releaseB], { kernelId: "k-missing" })?.installationId,
      "inst-c-rel",
    )
  }
})

test("row 3316: AppDeepLinkChip opens App on plain click, keeps real href for modifier/context open, and provides external browser button", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  host.className = "terminal-os"
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const opened: MatchedAppDeepLink[] = []
  const match = matchAppDeepLink("https://github.com/charioxai/chariox/pull/5071", [makeApp({ kernelId: "k-1", installationId: "inst-1" })])!

  await act(async () => {
    root.render(<AppDeepLinkChip match={match} label={match.href} onOpen={m => opened.push(m)} />)
  })

  const chip = host.querySelector<HTMLAnchorElement>('[data-app-deep-link="com.chariox.github"]')
  assert.ok(chip)
  assert.equal(chip.getAttribute("href"), "https://github.com/charioxai/chariox/pull/5071")
  assert.equal(chip.getAttribute("target"), "_blank")
  assert.equal(chip.textContent, "chariox #5071")

  const external = host.querySelector<HTMLAnchorElement>('[data-app-deep-link-external="com.chariox.github"]')
  assert.ok(external, "external HTTPS chip offers a direct open-in-browser control")
  assert.equal(external.getAttribute("href"), "https://github.com/charioxai/chariox/pull/5071")
  assert.equal(external.getAttribute("target"), "_blank")
  assert.equal(external.getAttribute("aria-label"), "Open chariox #5071 in browser")

  // Phone / coarse-pointer touch target stays 44x44 without inflating line height or overlapping the chip.
  const linkStyles = document.getElementById("chariox-app-link-styles")?.textContent ?? ""
  assert.doesNotMatch(linkStyles, /\.ap-app-link-group\s*\{[^}]*overflow:\s*hidden/, "group must not clip the 44px vertical touch pseudo-element")
  assert.match(linkStyles, /@media \(max-width: 700px\), \(pointer: coarse\)\s*\{[^}]*\.terminal-os \.ap-app-link-external\s*\{\s*min-width:\s*44px;\s*\}/)
  assert.match(linkStyles, /\.terminal-os \.ap-app-link::after,\s*\.terminal-os \.ap-app-link-external::after\s*\{[^}]*left:\s*0;\s*right:\s*0;[^}]*height:\s*44px;/)

  // Plain left click opens the App and prevents browser navigation.
  const plainClick = new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0 })
  await act(async () => { chip.dispatchEvent(plainClick) })
  assert.equal(plainClick.defaultPrevented, true)
  assert.equal(opened.length, 1)

  // Cmd/Ctrl-click lets the browser open GitHub natively without opening the App.
  const cmdClick = new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0, metaKey: true })
  await act(async () => { chip.dispatchEvent(cmdClick) })
  assert.equal(cmdClick.defaultPrevented, false)
  assert.equal(opened.length, 1)

  // Custom markdown link label is preserved when author named the link.
  await act(async () => {
    root.render(<AppDeepLinkChip match={match} label="Fix clock (#5071)" onOpen={m => opened.push(m)} />)
  })
  assert.equal(host.querySelector('[data-app-deep-link="com.chariox.github"]')?.textContent, "Fix clock (#5071)")

  // chariox-app:// link has no external browser button.
  const internalMatch = matchAppDeepLink("chariox-app://com.chariox.github/pull/charioxai/chariox/5071", [makeApp({ kernelId: "k-1", installationId: "inst-1" })])!
  await act(async () => {
    root.render(<AppDeepLinkChip match={internalMatch} onOpen={m => opened.push(m)} />)
  })
  assert.equal(host.querySelector('[data-app-deep-link-external]'), null)
})

test("row 3316: unconnected GitHub stays a plain Browser link in PaneContent; connected GitHub renders the chip and opens the App", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  host.className = "terminal-os"
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const opened: Array<{ kernel: KernelId; installationId: string; nav?: AppNavigationRequest }> = []
  const renderTranscript = (ready: boolean) => {
    const apps = [makeApp({ kernelId: "k-1", installationId: "inst-1", linksReady: ready })]
    const renderer = createDesktopAppLinkRenderer(apps, (kernel, installationId, _name, _mode, nav) => {
      opened.push({ kernel, installationId, nav })
    })
    return (
      <PaneMentionContext.Provider value={{ kernelId: "k-1" as KernelId, roomId: "room-1", agents: [], go: () => {} }}>
        <PaneAppLinkContext.Provider value={renderer}>
          <PaneMarkdown text="Review https://github.com/charioxai/chariox/pull/5071 please." />
        </PaneAppLinkContext.Provider>
      </PaneMentionContext.Provider>
    )
  }

  await act(async () => root.render(renderTranscript(false)))
  assert.equal(host.querySelector('[data-app-deep-link]'), null, "unconnected App must not hijack HTTPS links")
  const rawLink = host.querySelector<HTMLAnchorElement>('a[href="https://github.com/charioxai/chariox/pull/5071"]')
  assert.ok(rawLink)

  await act(async () => root.render(renderTranscript(true)))
  const chip = host.querySelector<HTMLAnchorElement>('[data-app-deep-link="com.chariox.github"]')
  assert.ok(chip)
  assert.equal(chip.textContent, "chariox #5071")
  await act(async () => { chip.dispatchEvent(new window.MouseEvent("click", { bubbles: true, cancelable: true, button: 0 })) })
  assert.equal(opened.length, 1)
  assert.equal(opened[0]!.nav?.route, "/pull/charioxai/chariox/5071")
})

const memoryClientStorage = (): ClientStorage => {
  const store = new Map<string, string>()
  return {
    read: key => {
      const raw = store.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write: (key, value) => {
      store.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
}

test("row 3316: useAppLinkReadiness queries only own online link-capable Apps, caches synchronously, and updates on account grant", async t => {
  const storage = memoryClientStorage()
  const requests: Array<{ kernelId: string; installationId: string }> = []
  let connected = false
  const navigator = {
    requestKernel: async (kernelId: KernelId, request: { ListAppAccounts?: { installation_id: string } }) => {
      const installationId = request.ListAppAccounts?.installation_id ?? ""
      requests.push({ kernelId, installationId })
      return {
        AppAccounts: {
          installation_id: installationId,
          credentials: [{ credential: "github", origin: "https://api.github.com", routes: 10, safety: "read" }],
          accounts: connected ? [{ account: "github", credential: "github", vault_credential_id: "v-1", allow: "read", bound_at_ms: 1 }] : [],
        },
      }
    },
  } as unknown as Navigator

  const apps = [
    makeApp({ kernelId: "k-own", installationId: "inst-gh", generation: "g1" }),
    makeApp({ kernelId: "k-own", installationId: "inst-no-links", links: undefined, generation: "g1" }),
    makeApp({ kernelId: "k-shared", installationId: "inst-shared", shared: true, generation: "g1" }),
    makeApp({ kernelId: "k-offline", installationId: "inst-offline", online: false, generation: "g1" }),
  ]

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: ReadonlyMap<string, boolean> = new Map()
  function Probe() {
    latest = useAppLinkReadiness(navigator, apps, storage)
    return null
  }

  await act(async () => root.render(<Probe />))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
  assert.deepEqual(requests, [{ kernelId: "k-own", installationId: "inst-gh" }])
  assert.equal(latest.get("k-own\0inst-gh"), false)

  // After connecting GitHub, notifyAppAccountsChanged refreshes readiness immediately and caches true in storage.
  connected = true
  await act(async () => {
    notifyAppAccountsChanged("k-own" as KernelId, "inst-gh")
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  assert.equal(latest.get("k-own\0inst-gh"), true)

  // Fresh mount reads cached readiness synchronously on frame 1 (zero layout shift before network finishes).
  let firstRenderReady: boolean | undefined
  function ReloadProbe() {
    const map = useAppLinkReadiness(
      { requestKernel: () => new Promise(() => {}) } as unknown as Navigator,
      [apps[0]!],
      storage,
    )
    if (firstRenderReady === undefined) firstRenderReady = map.get("k-own\0inst-gh")
    return null
  }
  await act(async () => root.render(<ReloadProbe />))
  assert.equal(firstRenderReady, true)
})

test("row 3316: agent parity app.open_link opens the matching connected own App read-only and refuses shared/unconnected", async () => {
  const opened: Array<{ kernelId: KernelId; installationId: string; name: string; navigation?: AppNavigationRequest }> = []
  const ownKernel = { id: "k-own" as KernelId, name: "Home", connectivity: { state: "connected" }, projects: [] } as unknown as OutlineKernel
  const sharedKernel = { id: "k-shared" as KernelId, name: "GuestHost", shared: true, connectivity: { state: "connected" }, projects: [] } as unknown as OutlineKernel

  const makeContext = (linkApps: readonly (AppLinkDescriptor & { readonly kernelId: KernelId })[]): ShellUiContext => ({
    outline: [ownKernel, sharedKernel],
    currentKernel: ownKernel,
    linkApps,
    openAppView: (kernelId: KernelId, installationId: string, name: string, _mode?: unknown, navigation?: AppNavigationRequest) => {
      opened.push({ kernelId, installationId, name, navigation })
    },
  } as unknown as ShellUiContext)

  const ok = await runShellUiAction(
    makeContext([
      makeApp({ kernelId: "k-shared", installationId: "inst-shared", shared: true }),
      makeApp({ kernelId: "k-own", installationId: "inst-own", linksReady: true }),
    ]),
    "app.open_link",
    { url: "https://github.com/charioxai/chariox/pull/5071", machine: "GuestHost" },
  )
  assert.equal(opened.length, 1)
  assert.equal(opened[0]!.kernelId, "k-own")
  assert.equal(opened[0]!.installationId, "inst-own")
  assert.equal(opened[0]!.navigation?.route, "/pull/charioxai/chariox/5071")
  assert.deepEqual(opened[0]!.navigation?.params, { owner: "charioxai", repo: "chariox", number: "5071" })
  assert.equal(ok.route, "/pull/charioxai/chariox/5071")

  // Unconnected or shared-only must fail clearly instead of opening a shared or unconnected App.
  await assert.rejects(
    async () => runShellUiAction(
      makeContext([
        makeApp({ kernelId: "k-shared", installationId: "inst-shared", shared: true }),
        makeApp({ kernelId: "k-own", installationId: "inst-own", linksReady: false }),
      ]),
      "app.open_link",
      { url: "https://github.com/charioxai/chariox/pull/5071" },
    ),
    (error: { code?: string }) => error.code === "app_link_not_matched",
  )
})

test("row 3316: PhoneAssistantHostSlot is inside PaneAppLinkContext and matching 200 links stays fast and deterministic", async () => {
  const { readFileSync } = await import("node:fs")
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  const providerIdx = indexSource.indexOf("<PaneAppLinkContext.Provider value={appLinkContext}>")
  const phoneAssistantIdx = indexSource.indexOf("<PhoneAssistantHostSlot")
  assert.ok(providerIdx !== -1 && phoneAssistantIdx !== -1 && providerIdx < phoneAssistantIdx, "PaneAppLinkContext.Provider must wrap PhoneAssistantHostSlot")

  const apps = [
    makeApp({ kernelId: "k-1", installationId: "inst-1" }),
    makeApp({ kernelId: "k-2", installationId: "inst-2" }),
  ]
  const started = performance.now()
  for (let i = 1; i <= 200; i += 1) {
    const m = matchAppDeepLink(`https://github.com/charioxai/chariox/pull/${i}`, apps, { kernelId: "k-1" })
    assert.equal(m?.title, `chariox #${i}`)
  }
  assert.ok(performance.now() - started < 200, "200 PR link matches must complete quickly without overhead")
})


// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import {
  applyDesktopFullscreen,
  authorizeDesktopFullscreenSender,
  buildContextMenuSpec,
  buildElectronMenuSpec,
  buildLoadErrorDataUrl,
  buildLoadErrorPageHtml,
  controlPlaneLaunchUrl,
  createElectronSecurityPolicy,
  createLoadErrorRetryHref,
  DEFAULT_CLOUD_CONTROL_PLANE_URL,
  DESKTOP_FULLSCREEN_CHANNELS,
  ELECTRON_ERR_ABORTED,
  ELECTRON_ERR_CONNECTION_REFUSED,
  formatBlockedNavigation,
  formatLoadErrorMessage,
  isBenignLoadAbort,
  MAX_AUTH_ORIGIN_HOPS,
  MAX_SIGN_IN_HOP_MS,
  MAX_SIGN_IN_HOP_STEPS,
  parseElectronLaunchOptions,
  pinnedUserDataPath,
  resolveActivateMode,
  resolveElectronLaunchTarget,
  sanitizeDisplayUrl,
  shouldRecoverLocalReload,
} from "./electron-policy.js"

test("controlPlaneLaunchUrl normalizes root to /terminal and rejects insecure or credentialed URLs", () => {
  assert.equal(controlPlaneLaunchUrl().href, `${DEFAULT_CLOUD_CONTROL_PLANE_URL}/terminal`)
  assert.equal(controlPlaneLaunchUrl("https://staging.chariox.com").href, "https://staging.chariox.com/terminal")
  assert.equal(controlPlaneLaunchUrl("https://staging.chariox.com/terminal?ui=os").href, "https://staging.chariox.com/terminal?ui=os")
  assert.equal(
    controlPlaneLaunchUrl("http://127.0.0.1:4100", { allowLoopbackHttp: true }).href,
    "http://127.0.0.1:4100/terminal",
  )

  for (const invalid of [
    "http://chariox.com/terminal",
    "http://127.0.0.1:4100/terminal",
    "https://user:pass@chariox.com/terminal",
    "file:///etc/passwd",
    "javascript:alert(1)",
    "not a url",
  ]) {
    assert.throws(() => controlPlaneLaunchUrl(invalid), /Invalid control-plane launch address/)
  }
})

test("resolveElectronLaunchTarget prefers local machine offline in auto mode and falls back to Cloud when local kernel is unavailable", async () => {
  const localUrl = new URL("http://127.0.0.1:41234/terminal?local_ui=1#local_ui_ticket=tok")
  const autoOpts = parseElectronLaunchOptions([], {})

  const localTarget = await resolveElectronLaunchTarget(autoOpts, async () => localUrl)
  assert.equal(localTarget.mode, "local")
  assert.equal(localTarget.url.href, localUrl.href)
  assert.equal(localTarget.localOrigin, "http://127.0.0.1:41234")
  assert.equal(localTarget.controlPlaneOrigin, DEFAULT_CLOUD_CONTROL_PLANE_URL)

  const cloudFallback = await resolveElectronLaunchTarget(autoOpts, async () => { throw new Error("kernel not running") })
  assert.equal(cloudFallback.mode, "cloud")
  assert.equal(cloudFallback.url.href, `${DEFAULT_CLOUD_CONTROL_PLANE_URL}/terminal`)
  assert.equal(cloudFallback.localOrigin, null)
  assert.equal(cloudFallback.controlPlaneOrigin, DEFAULT_CLOUD_CONTROL_PLANE_URL)

  const explicitCloud = parseElectronLaunchOptions(["--cloud", "--cloud-url=https://staging.chariox.com"], {})
  let probed = false
  const cloudTarget = await resolveElectronLaunchTarget(explicitCloud, async () => { probed = true; return localUrl })
  assert.equal(probed, false, "--cloud mode must not probe local kernel")
  assert.equal(cloudTarget.mode, "cloud")
  assert.equal(cloudTarget.url.href, "https://staging.chariox.com/terminal")

  const explicitLocal = parseElectronLaunchOptions(["--local"], {})
  await assert.rejects(
    resolveElectronLaunchTarget(explicitLocal, async () => { throw new Error("not running") }),
    /not running/,
  )
})

test("Electron security policy allows Connect-an-account Cloud windows and multi-hop /auth/ OIDC login while blocking untrusted origins and srcdoc permissions", () => {
  const policy = createElectronSecurityPolicy({
    localOrigin: "http://127.0.0.1:41234",
    controlPlaneOrigin: "https://chariox.com",
  })

  // Permission fencing: trusted app origins get mic/notifications/clipboard/fullscreen;
  // opaque srcdoc frames (App Views / Mirror2), IdPs, and third-party origins are always denied.
  for (const perm of ["media", "notifications", "clipboard-read", "clipboard-sanitized-write", "fullscreen"]) {
    assert.equal(policy.evaluatePermission(perm, "http://127.0.0.1:41234/terminal", "http://127.0.0.1:41234/terminal"), true)
    assert.equal(policy.evaluatePermission(perm, "https://chariox.com/terminal", "https://chariox.com/terminal"), true)
    assert.equal(policy.evaluatePermission(perm, "about:srcdoc", "http://127.0.0.1:41234/terminal"), false, `${perm} must be denied for srcdoc frames`)
    assert.equal(policy.evaluatePermission(perm, "null", "https://chariox.com/terminal"), false)
    assert.equal(policy.evaluatePermission(perm, "https://evil.example/", "https://chariox.com/terminal"), false)
  }
  assert.equal(policy.evaluatePermission("geolocation", "https://chariox.com/terminal", "https://chariox.com/terminal"), false)
  assert.equal(policy.evaluatePermission("usb", "http://127.0.0.1:41234/terminal", "http://127.0.0.1:41234/terminal"), false)

  // Window open policy: local popups AND Cloud "Connect an account" stay inside Electron;
  // external https: links open externally; non-https schemes are denied.
  const guard = policy.createWebContentsGuard()
  assert.equal(guard.onWindowOpen("http://127.0.0.1:41234/terminal?room=r1"), "allow-app-window")
  assert.equal(guard.onWindowOpen("https://chariox.com/terminal"), "allow-app-window")
  assert.equal(guard.onWindowOpen("https://docs.example.org/guide"), "open-external")
  assert.equal(guard.onWindowOpen("file:///etc/passwd"), "deny")
  assert.equal(guard.onWindowOpen("javascript:alert(1)"), "deny")

  // Unrelated cross-origin redirect from /terminal (not /auth/) is denied.
  assert.equal(guard.onWillRedirect("https://chariox.com/terminal", "https://evil.example/phish"), "deny")
  assert.equal(guard.activeAuthOrigin, null)

  // Multi-hop /terminal -> 302 /auth/login -> 302 WorkOS -> 302 Google SSO -> callback -> /terminal works cleanly!
  // Note: contents.getURL() remains "" or /terminal during an unbroken redirect chain.
  assert.equal(guard.onWillRedirect("", "https://chariox.com/auth/login?returnTo=%2Fterminal"), "allow")
  assert.equal(guard.onWillRedirect("", "https://id.workos.com/user_management/authorize?client=1"), "allow")
  assert.equal(guard.activeAuthOrigin, "https://id.workos.com")
  assert.equal(guard.onWillNavigate("https://id.workos.com/login", "https://id.workos.com/login/submit"), "allow")
  assert.equal(guard.onWillRedirect("https://id.workos.com/login/submit", "https://accounts.google.com/o/oauth2/auth"), "allow")
  assert.equal(guard.activeAuthOrigin, "https://accounts.google.com")
  // IdP origin NEVER gets app permissions!
  assert.equal(policy.evaluatePermission("media", "https://accounts.google.com/o/oauth2/auth", "https://accounts.google.com/o/oauth2/auth"), false)
  // Returning to Cloud callback clears authOrigin so general browsing stays blocked.
  assert.equal(guard.onWillRedirect("https://accounts.google.com/o/oauth2/auth", "https://chariox.com/auth/callback?code=ok"), "allow")
  assert.equal(guard.activeAuthOrigin, null)
  guard.onDidNavigate("https://chariox.com/terminal")
  assert.equal(guard.onWillNavigate("https://chariox.com/terminal", "https://example.org/"), "open-external")
  assert.equal(guard.onWillNavigate("https://chariox.com/terminal", "file:///tmp/x"), "deny")
})

test("Electron auth guard follows client-side /auth/ and cross-origin IdP will-navigate hops within hop budget", () => {
  const policy = createElectronSecurityPolicy({
    localOrigin: "http://127.0.0.1:41234",
    controlPlaneOrigin: "https://staging.chariox.com",
  })
  const guard = policy.createWebContentsGuard()

  // Client-side navigation (window.location / link) from /auth/login to WorkOS AuthKit stays inside Electron.
  assert.equal(
    guard.onWillNavigate("https://staging.chariox.com/auth/login?returnTo=%2Fterminal", "https://chariox.authkit.app/login"),
    "allow",
  )
  assert.equal(guard.activeAuthOrigin, "https://chariox.authkit.app")

  // Clicking "Continue with Google" via form/link (will-navigate, not 302) stays inside Electron.
  assert.equal(
    guard.onWillNavigate("https://chariox.authkit.app/login", "https://accounts.google.com/o/oauth2/v2/auth"),
    "allow",
  )
  assert.equal(guard.activeAuthOrigin, "https://accounts.google.com")

  // target="_blank" links during auth (e.g. Privacy Policy) still open in the system browser.
  assert.equal(guard.onWindowOpen("https://policies.google.com/privacy"), "open-external")

  // Bounded hop budget prevents an active auth flow from turning into general browsing.
  for (let hop = 3; hop <= MAX_AUTH_ORIGIN_HOPS; hop += 1) {
    assert.equal(
      guard.onWillNavigate("https://accounts.google.com/step", `https://idp-${hop}.example.com/auth`),
      "allow",
    )
  }
  assert.equal(
    guard.onWillNavigate(`https://idp-${MAX_AUTH_ORIGIN_HOPS}.example.com/auth`, "https://overflow.example.com/browse"),
    "open-external",
  )

  // Returning to Cloud callback clears auth state and hop count immediately so later links open externally.
  assert.equal(
    guard.onWillRedirect("https://accounts.google.com/o/oauth2/v2/auth", "https://staging.chariox.com/auth/callback?code=ok"),
    "allow",
  )
  assert.equal(guard.activeAuthOrigin, null)
  guard.onDidNavigate("https://staging.chariox.com/terminal")
  assert.equal(guard.onWillNavigate("https://staging.chariox.com/terminal", "https://accounts.google.com/"), "open-external")
})

test("buildElectronMenuSpec wires Cmd+W close, DevTools, Edit roles, and Local/Cloud switchers on macOS and Linux", () => {
  const macMenus = buildElectronMenuSpec("darwin", "Chariox")
  const macRoles = macMenus.flatMap(menu => menu.submenu.flatMap(item => "role" in item ? [item.role] : []))
  const macActions = macMenus.flatMap(menu => menu.submenu.flatMap(item => "action" in item ? [item.action] : []))
  assert.equal(macMenus[0]?.label, "Chariox")
  assert.ok(macRoles.includes("close"), "macOS must include role: close so Cmd+W closes the Electron window")
  assert.ok(macRoles.includes("toggleDevTools"), "macOS View menu must include toggleDevTools")
  assert.ok(macRoles.includes("pasteAndMatchStyle"), "macOS Edit menu must include pasteAndMatchStyle")
  assert.ok(macRoles.includes("reload"))
  assert.deepEqual(macActions, ["openLocal", "openCloud"])

  const linuxMenus = buildElectronMenuSpec("linux", "Chariox")
  const linuxRoles = linuxMenus.flatMap(menu => menu.submenu.flatMap(item => "role" in item ? [item.role] : []))
  const linuxActions = linuxMenus.flatMap(menu => menu.submenu.flatMap(item => "action" in item ? [item.action] : []))
  assert.ok(linuxRoles.includes("close"))
  assert.ok(linuxRoles.includes("toggleDevTools"))
  assert.deepEqual(linuxActions, ["openLocal", "openCloud"])
})

test("buildContextMenuSpec exposes native Cut/Copy/Paste for editable fields and Copy for selections only", () => {
  const editRoles = buildContextMenuSpec({ isEditable: true, selectionText: "" }).flatMap(item => "role" in item ? [item.role] : [])
  assert.deepEqual(editRoles, ["undo", "redo", "cut", "copy", "paste", "selectAll"])

  const copyRoles = buildContextMenuSpec({ isEditable: false, selectionText: "hello world" }).flatMap(item => "role" in item ? [item.role] : [])
  assert.deepEqual(copyRoles, ["copy"])

  assert.deepEqual(buildContextMenuSpec({ isEditable: false, selectionText: "   " }), [])
})

test("local reload recovery, benign abort detection, and Dock activate mode preserve clean UX", () => {
  assert.equal(isBenignLoadAbort({ errno: ELECTRON_ERR_ABORTED }), true)
  assert.equal(isBenignLoadAbort({ code: "ERR_ABORTED" }), true)
  assert.equal(isBenignLoadAbort({ errno: ELECTRON_ERR_CONNECTION_REFUSED }), false)
  assert.equal(isBenignLoadAbort(null), false)

  assert.equal(
    shouldRecoverLocalReload({
      isMainFrame: true,
      errorCode: ELECTRON_ERR_CONNECTION_REFUSED,
      validatedUrl: "http://127.0.0.1:41234/terminal?local_ui=1",
      localOrigin: "http://127.0.0.1:41234",
      alreadyRetried: false,
    }),
    true,
  )
  assert.equal(
    shouldRecoverLocalReload({
      isMainFrame: true,
      errorCode: ELECTRON_ERR_CONNECTION_REFUSED,
      validatedUrl: "http://127.0.0.1:41234/terminal?local_ui=1",
      localOrigin: "http://127.0.0.1:41234",
      alreadyRetried: true,
    }),
    false,
    "recovery must be one-shot so a stopped kernel cannot loop",
  )
  assert.equal(
    shouldRecoverLocalReload({
      isMainFrame: false,
      errorCode: ELECTRON_ERR_CONNECTION_REFUSED,
      validatedUrl: "http://127.0.0.1:41234/terminal?local_ui=1",
      localOrigin: "http://127.0.0.1:41234",
      alreadyRetried: false,
    }),
    false,
  )
  assert.equal(
    shouldRecoverLocalReload({
      isMainFrame: true,
      errorCode: ELECTRON_ERR_CONNECTION_REFUSED,
      validatedUrl: "https://staging.chariox.com/terminal",
      localOrigin: "http://127.0.0.1:41234",
      alreadyRetried: false,
    }),
    false,
  )

  assert.equal(resolveActivateMode("cloud", "auto"), "cloud")
  assert.equal(resolveActivateMode("local", "auto"), "auto")
  assert.equal(resolveActivateMode("cloud", "local"), "local")
  assert.equal(resolveActivateMode("local", "cloud"), "cloud")
})

test("tracker#390 (a): load failures render an in-window error page with Retry and electron.ts never calls dialog.showErrorBox", () => {
  const electronSource = readFileSync(new URL("../src/electron.ts", import.meta.url), "utf8")
  assert.equal(
    electronSource.includes("showErrorBox"),
    false,
    "electron.ts must render load failures inside the window instead of blocking with dialog.showErrorBox",
  )

  const retryHref = createLoadErrorRetryHref("abc123")
  assert.equal(retryHref, "https://retry.chariox.invalid/abc123")
  const retryGuard = createElectronSecurityPolicy({
    localOrigin: null,
    controlPlaneOrigin: "https://staging.chariox.com",
  }).createWebContentsGuard()
  assert.equal(retryGuard.onWillNavigate("https://staging.chariox.com/terminal", retryHref), "deny")
  assert.equal(retryGuard.onWindowOpen(retryHref), "deny")
  assert.equal(
    sanitizeDisplayUrl("http://127.0.0.1:41234/terminal?local_ui=1#local_ui_ticket=secret-token"),
    "http://127.0.0.1:41234/terminal",
    "query and hash secrets must never be rendered in error pages",
  )

  const formatted = formatLoadErrorMessage(
    Object.assign(new Error("ERR_CERT_AUTHORITY_INVALID (-202) loading 'https://chariox.com/terminal'"), {
      code: "ERR_CERT_AUTHORITY_INVALID",
    }),
    "cloud",
  )
  assert.equal(formatted.title, "Cannot open Chariox Cloud")
  assert.match(formatted.detail ?? "", /ERR_CERT_AUTHORITY_INVALID/)

  const html = buildLoadErrorPageHtml({
    title: formatted.title,
    message: formatted.message,
    detail: "<script>alert(1)</script> ERR_CERT_AUTHORITY_INVALID",
    targetUrl: "https://chariox.com/terminal?secret=1#frag",
    retryHref,
  })
  assert.match(html, /Cannot open Chariox Cloud/)
  assert.match(html, /data-action="retry"/)
  assert.match(html, new RegExp(`href="${retryHref}"`))
  assert.match(html, />Retry</)
  assert.equal(html.includes("<script>"), false, "error detail must be HTML-escaped")
  assert.equal(html.includes("secret=1"), false, "query params must be stripped from displayed target URL")
  assert.equal(html.includes("#frag"), false, "hash fragments must be stripped from displayed target URL")

  const dataUrl = buildLoadErrorDataUrl({
    title: formatted.title,
    message: formatted.message,
    detail: formatted.detail,
    targetUrl: "https://chariox.com/terminal",
    retryHref,
  })
  assert.ok(dataUrl.startsWith("data:text/html;charset=utf-8,"))
})

const CLOUD = "https://staging.chariox.com"
const CLOUD_TERMINAL = `${CLOUD}/terminal`
const LOCAL_TERMINAL = "http://127.0.0.1:41234/terminal"
const GATE = "https://gate.example.test"
const GATE_LOGIN = `${GATE}/sign-in?return=%2Fterminal`
const GATE_VERIFY = `${GATE}/verify`
const IDP_LOGIN = "https://idp.example.net/authorize"

function signInPolicy() {
  return createElectronSecurityPolicy({ localOrigin: "http://127.0.0.1:41234", controlPlaneOrigin: CLOUD })
}

function guardOnGate(now?: () => number) {
  const guard = signInPolicy().createWebContentsGuard(now)
  guard.onAppLoad(CLOUD_TERMINAL)
  guard.onDidStartNavigation(CLOUD_TERMINAL)
  assert.equal(guard.onWillRedirect("", GATE_LOGIN), "allow")
  guard.onDidNavigate(GATE_LOGIN)
  assert.equal(guard.activeAuthOrigin, GATE)
  return guard
}

test("tracker#390 (b): the app's own Cloud load may be redirected to one https sign-in page and back", () => {
  const guard = guardOnGate()
  assert.equal(signInPolicy().evaluatePermission("media", GATE_LOGIN, GATE_LOGIN), false)
  guard.onDidStartNavigation(GATE_VERIFY)
  assert.equal(guard.onWillNavigate(GATE_LOGIN, GATE_VERIFY), "allow")
  assert.equal(guard.onWillRedirect(GATE_LOGIN, `${CLOUD}/authorized?nonce=xyz`), "allow")
  assert.equal(guard.activeAuthOrigin, null)
  assert.equal(guard.onWillRedirect(GATE_LOGIN, CLOUD_TERMINAL), "allow")
  // The hop ended with the return: the control plane cannot bounce the window out again.
  assert.equal(guard.onWillRedirect(GATE_LOGIN, GATE_LOGIN), "deny")
  guard.onDidNavigate(CLOUD_TERMINAL)
  assert.equal(guard.onWillNavigate(CLOUD_TERMINAL, GATE_LOGIN), "open-external")

  // Same from a window that still shows the local UI, and after a redirect inside the control plane.
  const switched = signInPolicy().createWebContentsGuard()
  switched.onAppLoad(CLOUD_TERMINAL)
  switched.onDidStartNavigation(CLOUD_TERMINAL)
  assert.equal(switched.onWillRedirect(LOCAL_TERMINAL, `${CLOUD}/start`), "allow")
  assert.equal(switched.onWillRedirect(LOCAL_TERMINAL, GATE_LOGIN), "allow")
})

test("tracker#390 (b): links, scripts, popups and other redirects cannot start the sign-in hop", () => {
  const start = (prepare: (guard: ReturnType<ReturnType<typeof signInPolicy>["createWebContentsGuard"]>) => void) => {
    const guard = signInPolicy().createWebContentsGuard()
    prepare(guard)
    return guard.onWillRedirect(CLOUD_TERMINAL, GATE_LOGIN)
  }
  // A link or script to a control-plane address that redirects out. Electron reports start, then will-navigate.
  assert.equal(start(guard => {
    guard.onDidStartNavigation(`${CLOUD}/go`)
    assert.equal(guard.onWillNavigate(CLOUD_TERMINAL, `${CLOUD}/go`), "allow")
  }), "deny")
  // The page races the app's own load, with the very same address.
  assert.equal(start(guard => {
    guard.onAppLoad(CLOUD_TERMINAL)
    guard.onDidStartNavigation(CLOUD_TERMINAL)
    guard.onWillNavigate(CLOUD_TERMINAL, CLOUD_TERMINAL)
  }), "deny")
  assert.equal(start(guard => {
    guard.onAppLoad(CLOUD_TERMINAL)
    guard.onDidStartNavigation(`${CLOUD}/go`)
  }), "deny")
  // A finished app load leaves nothing behind.
  assert.equal(start(guard => {
    guard.onAppLoad(CLOUD_TERMINAL)
    guard.onDidStartNavigation(CLOUD_TERMINAL)
    guard.onDidNavigate(CLOUD_TERMINAL)
  }), "deny")
  // A popup window, or a reload or history step, was never announced by the host.
  assert.equal(start(guard => { guard.onDidStartNavigation(CLOUD_TERMINAL) }), "deny")
  // A local load is not a Cloud load.
  assert.equal(start(guard => {
    guard.onAppLoad(LOCAL_TERMINAL)
    guard.onDidStartNavigation(LOCAL_TERMINAL)
  }), "deny")

  const guard = signInPolicy().createWebContentsGuard()
  assert.equal(guard.onWillNavigate(CLOUD_TERMINAL, GATE_LOGIN), "open-external")
  assert.equal(guard.onWindowOpen(GATE_LOGIN), "open-external")
  for (const bad of ["http://gate.example.test/", "https://user:pass@gate.example.test/", "file:///etc/passwd"]) {
    guard.onAppLoad(CLOUD_TERMINAL)
    guard.onDidStartNavigation(CLOUD_TERMINAL)
    assert.equal(guard.onWillRedirect("", bad), "deny", bad)
  }
})

test("tracker#390 (b): a sign-in hop that leaves its host is stopped, including to an identity provider", () => {
  for (const other of [IDP_LOGIN, LOCAL_TERMINAL, "http://gate.example.test/", "https://gate.example.test:8443/", "file:///etc/passwd"]) {
    const byRedirect = guardOnGate()
    assert.equal(byRedirect.onWillRedirect(GATE_LOGIN, other), "deny", other)
    assert.equal(byRedirect.signInStopReason, "other-address")

    const byPage = guardOnGate()
    // Electron reports the start first; it must not end the hop by itself.
    byPage.onDidStartNavigation(other)
    assert.equal(byPage.onWillNavigate(GATE_LOGIN, other), "stop-sign-in", other)
    // A stopped hop stays stopped until the error page or a Retry replaces it.
    assert.equal(byPage.onWillNavigate(GATE_LOGIN, GATE_VERIFY), "stop-sign-in")
    byPage.onDidNavigate("data:text/html,error")
    assert.equal(byPage.signInStopReason, null)
    assert.equal(byPage.activeAuthOrigin, null)

    assert.equal(guardOnGate().onWindowOpen(other), "stop-sign-in", other)
  }

  const text = formatBlockedNavigation({
    reason: "other-address",
    signInOrigin: GATE,
    blockedUrl: `${IDP_LOGIN}?secret=1`,
  })
  assert.equal(text.title, "Sign-in stopped")
  assert.match(text.message, /must stay on https:\/\/gate\.example\.test/)
  assert.equal(text.detail, "Blocked: https://idp.example.net")
})

test("tracker#390 (b): a sign-in hop is bounded by time and by number of steps, but may always return", () => {
  let now = 1_000
  const slow = guardOnGate(() => now)
  now += MAX_SIGN_IN_HOP_MS
  assert.equal(slow.onWillNavigate(GATE_LOGIN, GATE_VERIFY), "allow")
  now += 1
  assert.equal(slow.onWillNavigate(GATE_LOGIN, GATE_VERIFY), "stop-sign-in")
  assert.equal(slow.signInStopReason, "too-long")

  const looping = guardOnGate()
  for (let step = 0; step < MAX_SIGN_IN_HOP_STEPS; step += 1) {
    assert.equal(looping.onWillRedirect(GATE_LOGIN, GATE_VERIFY), "allow")
  }
  assert.equal(looping.onWillRedirect(GATE_LOGIN, GATE_VERIFY), "deny")
  assert.equal(looping.signInStopReason, "too-many-steps")
  assert.equal(looping.onWillRedirect(GATE_LOGIN, CLOUD_TERMINAL), "allow")
})

test("tracker#390 (b): a Cloud load that starts /auth/ keeps the multi-provider sign-in path", () => {
  const guard = signInPolicy().createWebContentsGuard()
  guard.onAppLoad(CLOUD_TERMINAL)
  guard.onDidStartNavigation(CLOUD_TERMINAL)
  assert.equal(guard.onWillRedirect("", `${CLOUD}/auth/login`), "allow")
  assert.equal(guard.onWillRedirect("", "https://id.example.org/login"), "allow")
  assert.equal(guard.onWillNavigate("https://id.example.org/login", IDP_LOGIN), "allow")
  assert.equal(guard.onWillRedirect(IDP_LOGIN, `${CLOUD}/auth/callback?code=ok`), "allow")
})

test("tracker#390 (c): default Cloud address without configuration points to the live Cloud origin", () => {
  assert.equal(DEFAULT_CLOUD_CONTROL_PLANE_URL, "https://staging.chariox.com")
  const opts = parseElectronLaunchOptions([], {})
  assert.equal(opts.controlPlaneUrl.href, "https://staging.chariox.com/terminal")
})

test("tracker#392: the app is named Chariox and keeps the data folder people already have", () => {
  const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as { productName?: string }
  // Electron reads the menu's app name (About, Hide, Quit) from productName, and packagers name the bundle after it.
  assert.equal(manifest.productName, "Chariox")
  assert.equal(pinnedUserDataPath("/data", false), "/data/@chariox/desktop")
  assert.equal(pinnedUserDataPath("/data", true), null, "an explicit --user-data-dir wins")
})

test("Row 2467: Electron native fullscreen bridge allows trusted main frame only and transitions window without user gesture", async () => {
  const policy = createElectronSecurityPolicy({
    localOrigin: "http://127.0.0.1:41234",
    controlPlaneOrigin: "https://chariox.com",
  })

  // Main frame on trusted local or Cloud origins is authorized.
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: true,
    senderUrl: "http://127.0.0.1:41234/terminal",
    topLevelUrl: "http://127.0.0.1:41234/terminal",
  }), true)
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: true,
    senderUrl: "https://chariox.com/terminal",
    topLevelUrl: "https://chariox.com/terminal",
  }), true)

  // Subframes (including App View srcdoc iframes), sign-in pages, and untrusted origins are always denied.
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: false,
    senderUrl: "http://127.0.0.1:41234/terminal",
    topLevelUrl: "http://127.0.0.1:41234/terminal",
  }), false)
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: false,
    senderUrl: "about:srcdoc",
    topLevelUrl: "http://127.0.0.1:41234/terminal",
  }), false)
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: true,
    senderUrl: "https://id.workos.com/authorize",
    topLevelUrl: "https://id.workos.com/authorize",
  }), false)
  assert.equal(authorizeDesktopFullscreenSender(policy, {
    isMainFrame: true,
    senderUrl: "https://evil.example/",
    topLevelUrl: "https://chariox.com/terminal",
  }), false)

  // Window transition resolves asynchronously on enter-full-screen / leave-full-screen without user gesture.
  let isFs = false
  let destroyed = false
  const listeners = new Map<string, Set<() => void>>()
  const emit = (event: string) => {
    for (const fn of [...(listeners.get(event) ?? [])]) {
      listeners.get(event)?.delete(fn)
      fn()
    }
  }
  const fakeWin = {
    isDestroyed: () => destroyed,
    isFullScreen: () => isFs,
    setFullScreen: (flag: boolean) => {
      queueMicrotask(() => {
        isFs = flag
        emit(flag ? "enter-full-screen" : "leave-full-screen")
      })
    },
    once: (event: "enter-full-screen" | "leave-full-screen" | "closed", fn: () => void) => {
      if (!listeners.has(event)) listeners.set(event, new Set())
      listeners.get(event)!.add(fn)
    },
    removeListener: (event: "enter-full-screen" | "leave-full-screen" | "closed", fn: () => void) => {
      listeners.get(event)?.delete(fn)
    },
  }

  assert.equal(await applyDesktopFullscreen(fakeWin, true), true)
  assert.equal(isFs, true)
  // Idempotent when already in requested state.
  assert.equal(await applyDesktopFullscreen(fakeWin, true), true)
  assert.equal(await applyDesktopFullscreen(fakeWin, false), false)
  assert.equal(isFs, false)

  // Destroyed window rejects cleanly.
  destroyed = true
  await assert.rejects(() => applyDesktopFullscreen(fakeWin, true), /closed/)

  // Preload is copied to dist/ and gates exposure to main frame only with matching IPC channels.
  const preloadSrc = readFileSync(new URL("./electron-preload.cjs", import.meta.url), "utf8")
  assert.match(preloadSrc, /process\.isMainFrame/)
  assert.match(preloadSrc, /__charioxDesktopFullscreen/)
  assert.ok(preloadSrc.includes(DESKTOP_FULLSCREEN_CHANNELS.get))
  assert.ok(preloadSrc.includes(DESKTOP_FULLSCREEN_CHANNELS.set))
  assert.ok(preloadSrc.includes(DESKTOP_FULLSCREEN_CHANNELS.changed))
})

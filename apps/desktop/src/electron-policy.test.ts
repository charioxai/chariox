// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  controlPlaneLaunchUrl,
  createElectronSecurityPolicy,
  DEFAULT_CLOUD_CONTROL_PLANE_URL,
  parseElectronLaunchOptions,
  resolveElectronLaunchTarget,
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

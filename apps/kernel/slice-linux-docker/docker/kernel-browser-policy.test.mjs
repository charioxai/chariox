// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-11: kernel-owned managed policies for the kernel's own Chromium.
import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { chmod, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { blockedUrl, extensionManagementUrl, managedPolicy, writePolicyLayer } from "./kernel-browser-policy.mjs";
import { TAB_GROUPS_EXTENSION_ID } from "./kernel-browser-tab-groups.mjs";
import { browserLauncher, candidates, namespaceLauncher, pinnedChromium, policyLaunch, policyNamespaceAvailable } from "./kernel-browser-linux.mjs";

test("MP-11 the policy layer carries every compiled Chromium policy root", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-policy-"));
  try {
    const layer = await writePolicyLayer(root);
    for (const dir of ["chromium", "opt/chrome", "opt/chrome_for_testing"]) {
      assert.deepEqual(JSON.parse(await readFile(path.join(layer, dir, "policies/managed/chariox.json"), "utf8")), managedPolicy);
    }
  } finally { await rm(root, { recursive: true, force: true }); }
  await assert.rejects(writePolicyLayer("/tmp/a,b"), /not mountable/);
});

test("Row 1558: writePolicyLayer sets 0755 directories and 0644 policy files even under umask 0077", async () => {
  const previousUmask = process.umask(0o077);
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-policy-umask-"));
  try {
    const layer = await writePolicyLayer(root);
    assert.equal((await stat(layer)).mode & 0o777, 0o755, "overlay /etc root must be world-traversable");
    for (const dir of ["chromium/policies/managed", "opt/chrome/policies/managed", "opt/chrome_for_testing/policies/managed"]) {
      let current = layer;
      for (const segment of dir.split("/")) {
        current = path.join(current, segment);
        assert.equal((await stat(current)).mode & 0o777, 0o755, `${current} must be 0755`);
      }
      assert.equal((await stat(path.join(current, "chariox.json"))).mode & 0o777, 0o644, `${current}/chariox.json must be 0644`);
    }
  } finally {
    process.umask(previousUmask);
    await rm(root, { recursive: true, force: true });
  }
});

test("MP-11 the policy keeps the kernel's own CDP and the native browser UI usable", () => {
  // DeveloperToolsAvailability 2 refuses the kernel's CDP attach to every page.
  assert.equal(managedPolicy.DeveloperToolsAvailability, undefined);
  // Miguel 2026-10-15: Chrome's settings/internal pages, DevTools, downloads and printing are allowed;
  // files and view-source stay blocked; the password manager stays off (Vault-filled passwords).
  assert.deepEqual(managedPolicy.URLBlocklist, ["file://*", "view-source:*"]);
  assert.equal(managedPolicy.URLAllowlist, undefined);
  assert.equal(managedPolicy.DownloadRestrictions, undefined); assert.equal(managedPolicy.PrintingEnabled, undefined);
  assert.equal(managedPolicy.PasswordManagerEnabled, false);
  assert.equal(managedPolicy.BrowserSignin, 0); assert.equal(managedPolicy.BrowserGuestModeEnabled, false); assert.equal(managedPolicy.BrowserAddPersonEnabled, false);
  for (const url of ["chrome://settings/", "chrome://history/", "devtools://devtools/bundled/devtools_app.html", "chrome-untrusted://print/"]) assert.equal(blockedUrl(url), false, url);
  for (const url of ["file:///etc/hostname", "view-source:https://example.com/"]) assert.equal(blockedUrl(url), true, url);
  // Miguel 2026-10-15: the person installs and manages extensions from the Web Store as in any Chrome
  // (popups, options pages, chrome://extensions); nothing is sideloaded. Agents cannot (host refusal).
  assert.equal(managedPolicy.ExtensionInstallBlocklist, undefined);
  assert.deepEqual(managedPolicy.ExtensionInstallSources, ["https://chromewebstore.google.com/*"]); assert.equal(managedPolicy.BlockExternalExtensions, true);
  for (const blocked of ["chromewebstore.google.com", "chrome.google.com/webstore", "chrome-extension://*"]) assert(!managedPolicy.URLBlocklist.includes(blocked), blocked);
  assert.equal(managedPolicy.IncognitoModeAvailability, 1);
  // A same-size fullscreen window would put page pixels in the band crop (vidlat review, 2026-10-15).
  assert.equal(managedPolicy.FullscreenAllowed, false);
  assert.deepEqual(managedPolicy.ExtensionSettings, { [TAB_GROUPS_EXTENSION_ID]: { toolbar_pin: "default_unpinned" } }, "no pinned extension icon in the band");
  assert.equal(managedPolicy.WebAppInstallByUserEnabled, false);
  assert.match(managedPolicy.DefaultSearchProviderSearchURL, /^https:\/\/duckduckgo\.com\//);
  // Row 1346 (MP-11 privacy): exposing a local Pulse/PipeWire socket for playback must never allow
  // pages in the kernel browser to capture microphone or camera input.
  assert.equal(managedPolicy.AudioCaptureAllowed, false);
  assert.equal(managedPolicy.VideoCaptureAllowed, false);
});

test("MP-11 Chromium runs in a private namespace with the caller's own uid", () => {
  const launch = policyLaunch("/k/policy-etc", "/k/private", "/opt/chromium/chrome", ["--remote-debugging-pipe", "about:blank"], 1000, 1000, "/usr/bin/unshare", "/fixture/app-wasm-state-test");
  assert.equal(launch.command, "/usr/bin/unshare");
  assert.deepEqual(launch.args.slice(0, 4), ["--user", "--map-root-user", "--mount", "--"]);
  assert.deepEqual(launch.args.slice(-10), ["/usr/bin/unshare", "/k/policy-etc", "/k/private", "1000", "1000", "/fixture/app-wasm-state-test", "/opt/chromium/chrome", "--disable-setuid-sandbox", "--remote-debugging-pipe", "about:blank"]);
  assert.match(launch.args[6], /lowerdir=\$layer:\/etc" \/etc; \/usr\/bin\/mount --rbind "\$temporary" \/tmp; export TMPDIR=\/tmp; exec "\$launcher" --user --map-user="\$uid"/);
  assert.throws(() => policyLaunch("/k", "/k/private", "/c", [], 0, 0, undefined, "/fixture/app-wasm-state-test"), /invalid browser user/);
});

// Real host, stock Ubuntu 24.04 (2026-10-14, 168.119.96.126): AppArmor lets the user namespace
// be created but refuses its id map, so the namespaced launch never started Chromium.
test("MP-11 a refused private namespace is detected before launch", () => {
  const calls = [];
  assert.equal(policyNamespaceAvailable((command, args) => { calls.push([command, ...args]); return { status: 1 }; }, "/usr/bin/unshare"), false);
  assert.equal(policyNamespaceAvailable(() => ({ status: 0 }), "/usr/bin/unshare"), true);
  assert.deepEqual(calls, [["/usr/bin/unshare", "--user", "--map-root-user", "--mount", "--", "/bin/true"]]);
});

// Ubuntu >= 23.10: install-root.sh installs a root-owned launcher that the AppArmor
// profile chariox-browser-unshare admits; both namespace steps exec that launcher.
test("MP-11 the Setup-installed launcher creates both namespaces when it is root-owned", () => {
  const file = (uid, mode) => () => ({ isFile: () => true, uid, mode: 0o100000 | mode });
  assert.equal(namespaceLauncher(file(0, 0o755)), browserLauncher);
  assert.equal(namespaceLauncher(file(1000, 0o755)), "/usr/bin/unshare", "a user-owned file is never trusted");
  assert.equal(namespaceLauncher(file(0, 0o777)), "/usr/bin/unshare", "a writable file is never trusted");
  assert.equal(namespaceLauncher(() => { throw Object.assign(new Error("missing"), { code: "ENOENT" }); }), "/usr/bin/unshare");
  const launch = policyLaunch("/k/policy-etc", "/k/private", "/opt/chromium/chrome", ["about:blank"], 1000, 1000, browserLauncher, "/fixture/app-wasm-state-test");
  assert.equal(launch.command, browserLauncher);
  assert.match(launch.args[6], /exec "\$launcher" --user --map-user="\$uid"/);
  assert.deepEqual(launch.args.slice(7, 9), ["chariox-browser", browserLauncher]);
  const calls = [];
  policyNamespaceAvailable((command, args) => { calls.push(command); return { status: 0 }; }, browserLauncher);
  assert.deepEqual(calls, [browserLauncher]);
});

function etcMountFsType() {
  try {
    let rootType = null, etcType = null;
    for (const line of readFileSync("/proc/self/mountinfo", "utf8").split("\n")) {
      const sep = line.indexOf(" - ");
      if (sep === -1) continue;
      const mountPoint = line.slice(0, sep).split(" ")[4];
      const fsType = line.slice(sep + 3).split(" ")[0];
      if (mountPoint === "/etc") etcType = fsType;
      else if (mountPoint === "/") rootType = fsType;
    }
    return etcType ?? rootType;
  } catch { return null; }
}

function policyOverlaySkip() {
  if (!policyNamespaceAvailable()) return "private namespaces unavailable";
  // Containers whose /etc already sits on overlayfs often refuse nesting a user-namespace overlay over /etc.
  if (etcMountFsType() !== "overlay") return false;
  const probeRoot = mkdtempSync(path.join(os.tmpdir(), "chariox-overlay-probe-"));
  try {
    const layer = path.join(probeRoot, "layer"), target = path.join(probeRoot, "target");
    mkdirSync(layer); mkdirSync(target);
    const probe = spawnSync(
      namespaceLauncher(),
      ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", '/usr/bin/mount -t overlay overlay -o "lowerdir=$1:/etc" "$2"', "sh", layer, target],
      { stdio: "ignore", timeout: 5000 },
    );
    return probe.status === 0 ? false : "overlay mount over /etc unavailable on overlayfs root";
  } finally {
    rmSync(probeRoot, { recursive: true, force: true });
  }
}

const ciRequiresPolicyNamespace = Boolean(process.env.CI && process.env.CI !== "false" && process.env.CI !== "0") || process.env.GITHUB_ACTIONS === "true";
const overlaySkip = policyOverlaySkip();
const namespaceTest = (name, fn) => test(name, { skip: !ciRequiresPolicyNamespace && overlaySkip }, async () => {
  if (overlaySkip) assert.fail(`browser policy namespace test cannot skip in CI: ${overlaySkip}`);
  await fn();
});

// Browser namespaces must exclude the configured WASM data tree.
namespaceTest("MP-11 the kernel browser namespace never inherits App storage mounts", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-f5-"));
  try {
    const storage = path.join(root, "app-wasm-state-test"), temporary = path.join(root, "private"), layer = path.join(root, "layer");
    for (const dir of [path.join(storage, "u-1/i-a/data"), temporary, layer]) await mkdir(dir, { recursive: true });
    await writeFile(path.join(storage, "private-app-data"), "App private data");
    const probe = path.join(temporary, "probe.sh");
    await writeFile(probe, `#!/bin/sh\ntest ! -e "${storage}/private-app-data" || exit 42; cat /proc/self/mountinfo; echo "CWD=$(readlink /proc/self/cwd)"; echo hi > /tmp/inside && echo wrote\n`);
    await chmod(probe, 0o755);
    const launch = policyLaunch(layer, temporary, "/tmp/probe.sh", [], 1000, 1000, namespaceLauncher(), storage);
    // The outer namespace plays the host: it owns a mount under the storage root, as the helper does.
    const outer = 'mkdir -p "$1/u-1/i-a/data"; mount -t tmpfs host-storage "$1/u-1/i-a/data"; shift; exec "$@"';
    const run = spawnSync(namespaceLauncher(), ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", outer, "sh", storage, launch.command, ...launch.args], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024, timeout: 30000, cwd: root });
    assert.equal(run.status, 0, `${run.error ?? ""} ${run.signal ?? ""} ${run.stderr}`);
    assert.doesNotMatch(run.stdout, new RegExp(storage), "no App storage mount in the browser namespace");
    assert.match(run.stdout, / \/tmp /, "the private temporary directory is /tmp");
    assert.match(run.stdout, /overlay.* \/etc|\/etc .*overlay/, "the policy overlay is on /etc");
    assert.match(run.stdout, /^CWD=\/$/m, "the old root is not pinned by the browser's working directory");
    assert.match(run.stdout, /wrote/);
  } finally { await rm(root, { recursive: true, force: true }); }
});

// Row 2406: an owned desktop's runtime directory acquires FUSE sub-mounts (gvfs, doc)
// once Chromium has run on it; restarting Chromium on that preserved desktop must
// recursively bind $temporary onto /tmp so locked sub-mounts do not fail mount(2) with EINVAL.
namespaceTest("Row 2406: browser namespace bind-mounts a preserved temporary directory that holds locked sub-mounts", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-r2406-"));
  try {
    const storage = path.join(root, "app-wasm-state-test"), temporary = path.join(root, "private"), layer = path.join(root, "layer");
    for (const dir of [storage, temporary, layer]) await mkdir(dir, { recursive: true });
    await writeFile(path.join(temporary, "probe.sh"), "#!/bin/sh\necho ok > /tmp/restarted && cat /tmp/restarted\n");
    await chmod(path.join(temporary, "probe.sh"), 0o755);
    const launch = policyLaunch(layer, temporary, "/tmp/probe.sh", [], 1000, 1000, namespaceLauncher(), storage);
    // The outer namespace mounts a sub-mount inside $temporary, matching gvfs/doc on a preserved owned desktop.
    const outer = 'mkdir -p "$1/gvfs"; mount -t tmpfs desktop-portal "$1/gvfs"; shift; exec "$@"';
    const run = spawnSync(namespaceLauncher(), ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", outer, "sh", temporary, launch.command, ...launch.args], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024, timeout: 30000, cwd: root });
    assert.equal(run.status, 0, `${run.error ?? ""} ${run.signal ?? ""} ${run.stderr}`);
    assert.equal(run.stdout.trim(), "ok");
  } finally { await rm(root, { recursive: true, force: true }); }
});

// Row 2084: a sibling directory or symlink next to App storage can disappear between
// listing and mount --rbind (or readlink) when parallel browser launches share a parent
// directory. Skip vanished siblings without leaving phantom directories, while still
// failing closed if mount --rbind fails on an existing directory.
namespaceTest("Row 2084: browser namespace skips a sibling folder or symlink that vanishes during launch and fails closed on real mount errors", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-r2084-"));
  try {
    const storage = path.join(root, "app-wasm-state-test"), temporary = path.join(root, "private"), layer = path.join(root, "layer");
    const kept = path.join(root, "kept"), ephemeral = path.join(root, "ephemeral"), stillHere = path.join(root, "still-here");
    const vanishingLink = path.join(root, "vanishing-link"), binDir = path.join(root, "bin");
    for (const dir of [storage, temporary, layer, kept, ephemeral, stillHere, binDir]) await mkdir(dir, { recursive: true });
    await writeFile(path.join(storage, "private-app-data"), "secret");
    await writeFile(path.join(kept, "marker"), "kept-ok");
    await symlink(kept, vanishingLink);
    const probe = path.join(temporary, "probe.sh");
    await writeFile(probe, [
      "#!/bin/sh",
      `cat /tmp/verified`,
      `cat /proc/self/mountinfo`,
    ].join("\n") + "\n");
    await chmod(probe, 0o755);

    const mountWrapper = path.join(binDir, "mount-wrapper.sh");
    const realMount = path.join(binDir, "real-mount");
    await writeFile(mountWrapper, [
      "#!/bin/sh",
      `if [ "$1" = "--rbind" ] && [ "$2" = "${ephemeral}" ]; then rmdir "${ephemeral}" 2>/dev/null || :; fi`,
      `if [ -n "$FAIL_STILL_HERE" ] && [ "$1" = "--rbind" ] && [ "$2" = "${stillHere}" ]; then echo "mount: simulated permission error" >&2; exit 32; fi`,
      `if [ "$1" = "--rbind" ] && [ "$2" = "${temporary}" ] && [ "$3" = "/tmp" ]; then`,
      `  test ! -e "${storage}/private-app-data" || exit 42`,
      `  test ! -e "${ephemeral}" || exit 43`,
      `  test ! -L "${vanishingLink}" && test ! -e "${vanishingLink}" || exit 44`,
      `  cat "${kept}/marker" > "${temporary}/verified"`,
      `fi`,
      `exec "${realMount}" "$@"`,
    ].join("\n") + "\n");
    await chmod(mountWrapper, 0o755);

    const readlinkWrapper = path.join(binDir, "readlink");
    await writeFile(readlinkWrapper, [
      "#!/bin/sh",
      `if [ "$1" = "${vanishingLink}" ]; then rm -f "${vanishingLink}"; fi`,
      'exec /usr/bin/readlink "$@"',
    ].join("\n") + "\n");
    await chmod(readlinkWrapper, 0o755);

    const launch = policyLaunch(layer, temporary, "/tmp/probe.sh", [], 1000, 1000, namespaceLauncher(), storage);
    const outer = `touch "${realMount}"; /usr/bin/mount --bind /usr/bin/mount "${realMount}"; /usr/bin/mount --bind "${mountWrapper}" /usr/bin/mount; export PATH="${binDir}:$PATH"; exec "$@"`;

    // Case 1: sibling directory vanishes right before mount --rbind, sibling symlink vanishes right before readlink.
    const ok = spawnSync(namespaceLauncher(), ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", outer, "sh", launch.command, ...launch.args], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024, timeout: 30000, cwd: root });
    assert.equal(ok.status, 0, `${ok.error ?? ""} ${ok.signal ?? ""} ${ok.stderr}`);
    assert.match(ok.stdout, /^kept-ok/m);
    assert.ok(ok.stdout.includes(kept), "surviving sibling folder stays mounted");
    assert.ok(!ok.stdout.includes(ephemeral), "vanished sibling folder is not mounted");
    assert.ok(!ok.stdout.includes(storage), "App storage stays excluded");

    // Case 2: real mount --rbind error on an existing sibling directory still fails closed and reports stderr.
    const fail = spawnSync(namespaceLauncher(), ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", outer, "sh", launch.command, ...launch.args], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024, timeout: 30000, cwd: root, env: { ...process.env, FAIL_STILL_HERE: "1" } });
    assert.notEqual(fail.status, 0, "real mount failure on an existing directory must fail closed");
    assert.match(fail.stderr, /simulated permission error/);
  } finally { await rm(root, { recursive: true, force: true }); }
});

// Row 1558: the folders above the App storage are made anew in the browser's view of the machine.
namespaceTest("MP-11 the browser can pass the folders of its namespace when the kernel runs under umask 0077", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-umask-"));
  try {
    const temporary = path.join(root, "private"), layer = path.join(root, "layer");
    for (const dir of [temporary, layer]) await mkdir(dir);
    await writeFile(path.join(temporary, "probe.sh"), "#!/bin/sh\nstat -c '%n %a' /var /var/lib; umask\n");
    await chmod(path.join(temporary, "probe.sh"), 0o755);
    const launch = policyLaunch(layer, temporary, "/tmp/probe.sh", [], 1000, 1000, namespaceLauncher(), "/var/lib/chariox-absent-app-storage/state");
    const run = spawnSync("/bin/sh", ["-c", 'umask 077; exec "$@"', "sh", launch.command, ...launch.args], { encoding: "utf8", timeout: 30000, cwd: root });
    assert.equal(run.status, 0, `${run.error ?? ""} ${run.signal ?? ""} ${run.stderr}`);
    assert.deepEqual(run.stdout.trim().split("\n"), ["/var 755", "/var/lib 755", "0077"], "open folders, and the browser keeps the kernel's own umask");
  } finally { await rm(root, { recursive: true, force: true }); }
});

// Automated drills use DuckDuckGo as the home page (coordinator 2026-10-14, Google is
// manual-only); the product default stays the policy's until Miguel decides.
test("MP-11 an https home page override sets the native new tab and home page", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-policy-"));
  try {
    const read = async env => JSON.parse(await readFile(path.join(await writePolicyLayer(root, env), "chromium/policies/managed/chariox.json"), "utf8"));
    const home = await read({ CHARIOX_KERNEL_BROWSER_HOME_URL: "https://duckduckgo.com/" });
    assert.equal(home.NewTabPageLocation, "https://duckduckgo.com/"); assert.equal(home.HomepageLocation, "https://duckduckgo.com/");
    for (const value of ["http://duckduckgo.com/", "chrome://settings", "https://user:pw@example.com/", "not a url"])
      assert.equal((await read({ CHARIOX_KERNEL_BROWSER_HOME_URL: value })).NewTabPageLocation, managedPolicy.NewTabPageLocation, value);
  } finally { await rm(root, { recursive: true, force: true }); }
});

// Miguel 2026-10-14: the Setup installs one pinned Chromium; the kernel prefers it.
test("MP-11 the kernel browser prefers the Setup's pinned Chromium when it is root-owned", async () => {
  const lock = JSON.parse(await readFile(new URL("../../../../deploy/local-linux/kernel-browser-chromium.lock.json", import.meta.url), "utf8"));
  assert.equal(pinnedChromium, `/usr/lib/chariox/browser/chromium/${lock.version}/${lock.linux64.executable}`);
  const file = (uid, mode) => () => ({ isFile: () => true, uid, mode: 0o100000 | mode });
  assert.equal(candidates({}, file(0, 0o755))[0], pinnedChromium);
  assert.equal(candidates({}, file(1000, 0o755))[0], "/usr/bin/chromium", "a user-owned file is never preferred");
  assert.equal(candidates({}, () => { throw new Error("missing"); })[0], "/usr/bin/chromium");
});

test("MP-11 blocked schemes", () => {
  for (const url of ["file:///etc/passwd", "view-source:https://a.example/", "FILE:///etc/hostname"]) assert(blockedUrl(url), url);
  // Miguel 2026-10-15: Chrome's settings/internal pages and DevTools are allowed.
  for (const url of ["https://example.com/", "about:blank", "", null, "not a url", "chrome://extensions/", "chrome://settings/", "chrome-untrusted://x/", "devtools://devtools/x", "chrome-extension://abc/popup.html"]) assert(!blockedUrl(url), String(url));
  for (const url of ["chrome://extensions/", "chrome-extension://abc/options.html", "https://chromewebstore.google.com/detail/x/abc", "https://chrome.google.com/webstore/detail/abc", "CHROMEWEBSTORE.google.com/category/extensions"]) assert(extensionManagementUrl(url), url);
  for (const url of [
    " chrome://extensions/",
    "  chrome-extension://abc/options.html",
    "https://chromewebstore.google.com./detail/x/abc",
    "https://chrome.google.com./webstore/detail/abc",
    "https://chrome.google.com/WebStore/detail/abc",
  ]) assert(extensionManagementUrl(url), `must block normalized extension surface: ${url}`);
  for (const url of ["https://example.com/", "https://google.com/webstore", "https://chromewebstore.google.com.evil.example/", "not a url", null]) assert(!extensionManagementUrl(url), String(url));
});

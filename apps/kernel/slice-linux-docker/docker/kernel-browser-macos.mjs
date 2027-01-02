// MD-2: native macOS Chrome, no X server or desktop capture service.
import { execFile } from "node:child_process";
import { lstat, readdir, rm } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

// Chromium's MacAppCodeSignClone (chrome/browser/mac/code_sign_clone_manager.mm) APFS-clones
// the entire ~2 GB app bundle on every launch into /private/var/folders/.../X/<bundle>.code_sign_clone/
// and relies on an async shutdown helper (--type=code-sign-clone-cleanup) that never runs on SIGKILL
// or kernel process-group teardown. Disable it on kernel-launched Chrome/Chromium.
const MACOS_DISABLE_FEATURES = Object.freeze(["MacAppCodeSignClone"]);

// Known bundle clone directories for the macOS browsers candidates() launches.
const MANAGED_CLONE_BUNDLES = Object.freeze([
  {
    dirName: "com.google.Chrome.code_sign_clone",
    processPattern: /(?:^|\/)Google Chrome\.app\/Contents\/MacOS\/Google Chrome(?:\s|$)/,
  },
  {
    dirName: "org.chromium.Chromium.code_sign_clone",
    processPattern: /(?:^|\/)Chromium\.app\/Contents\/MacOS\/Chromium(?:\s|$)/,
  },
  {
    dirName: "com.google.chrome.for.testing.code_sign_clone",
    processPattern: /(?:^|\/)Google Chrome for Testing\.app\/Contents\/MacOS\/Google Chrome for Testing(?:\s|$)/,
  },
]);

const CLONE_ENTRY_PATTERN = /^code_sign_clone\.([A-Za-z0-9._-]{6})$/;
const DARWIN_USER_TEMP_PATTERN = /^(?:\/private)?\/var\/folders\/[^/]+\/[^/]+\/T\/?$/;
const CLEANUP_HELPER_FLAG = "--type=code-sign-clone-cleanup";
const CLEANUP_SUFFIX_PATTERN = /--unique-temp-dir-suffix=([A-Za-z0-9._-]{6})(?:\s|$)/;
const PS_LINE_PATTERN = /^\s*(\d+)\s+(?:(\d+)-)?(?:(\d+):)?(\d+):(\d+)\s+([A-Z][a-z]{2}\s+[A-Z][a-z]{2}\s+\d{1,2}\s+\d{2}:\d{2}:\d{2}\s+\d{4})(?:\s+(.*))?$/;
const SECURITY_AGENT_COMM_PATTERN = /(?:^|\/)SecurityAgent$/;

const DEFAULT_MIN_AGE_MS = 10 * 60_000;
const LIVE_START_BEFORE_MS = 60_000;
const LIVE_START_AFTER_MS = 10 * 60_000;
const DEFAULT_DEADLINE_MS = 4_000;

export function candidates(environment) {
  const applications = ["/Applications"];
  if (environment?.HOME && path.isAbsolute(environment.HOME)) applications.push(path.join(environment.HOME, "Applications"));
  return applications.flatMap(root => [
    path.join(root, "Chromium.app/Contents/MacOS/Chromium"),
    path.join(root, "Google Chrome.app/Contents/MacOS/Google Chrome"),
    path.join(root, "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
  ]);
}
// A Mac has no owned desktop and nothing captures a Chrome window there (the Room view reads the DOM mirror), so a
// headed kernel browser is only a stray window on the person's desktop. Headless Chrome keeps VideoToolbox decode.
export const headless = () => true;
// Chrome decodes video through VideoToolbox by default, headless included (HEVC measured 2026-10-31).
export function videoDecodeArguments() { return []; }
export function disableFeatures() { return [...MACOS_DISABLE_FEATURES]; }
export function launchEnvironment(environment) {
  const native = { ...environment };
  // MP-08/MP-10: unlike Linux, Browser has no private desktop on macOS.
  // Keep its pages in the clients instead of opening windows on the owner's screen.
  native.CHARIOX_KERNEL_BROWSER_HEADLESS = "1";
  delete native.DISPLAY;
  delete native.XAUTHORITY;
  delete native.WAYLAND_DISPLAY;
  return native;
}

function defaultRunCommand(command, args, options) {
  return execFileAsync(command, args, { encoding: "utf8", ...options });
}

function defaultRemoveEntry(targetPath) {
  return rm(targetPath, { recursive: true, force: true });
}

function translocationFromTempDir(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.split("/").includes("..")) return null;
  if (!DARWIN_USER_TEMP_PATTERN.test(trimmed)) return null;
  const normalized = trimmed.replace(/\/+$/, "");
  return `${normalized.slice(0, -1)}X`;
}

// Resolve macOS DIRHELPER_USER_LOCAL_TRANSLOCATION (/var/folders/<xx>/<yy>/X)
// strictly from DARWIN_USER_TEMP_DIR (or a validated /var/folders/.../T TMPDIR).
export async function resolveTranslocationDir(environment = process.env, runCommand = defaultRunCommand, maxTimeoutMs = 2000) {
  const budget = typeof maxTimeoutMs === "function" ? maxTimeoutMs() : maxTimeoutMs;
  if (budget > 0) {
    try {
      const result = await runCommand("/usr/bin/getconf", ["DARWIN_USER_TEMP_DIR"], {
        env: environment,
        timeout: Math.max(1, Math.min(2000, budget)),
        maxBuffer: 64 * 1024,
      });
      const resolved = translocationFromTempDir(result?.stdout);
      if (resolved) return resolved;
    } catch {}
  }
  return translocationFromTempDir(environment?.TMPDIR);
}

const BROWSER_OR_CLEANUP_HINT = /chrome|chromium|code[-_]sign[-_]clone/i;

function parsePsProcesses(stdout, nowMs) {
  if (typeof stdout !== "string") return null;
  const lines = stdout.split(/\r?\n/).filter(line => line.trim().length > 0);
  if (lines.length === 0) return null;
  const liveBrowsersByBundle = new Map(MANAGED_CLONE_BUNDLES.map(bundle => [bundle.dirName, []]));
  const activeCleanupSuffixes = new Set();
  let parsedLines = 0;
  for (const line of lines) {
    const match = PS_LINE_PATTERN.exec(line);
    if (!match) {
      if (BROWSER_OR_CLEANUP_HINT.test(line)) return null;
      continue;
    }
    const days = match[2] ? Number(match[2]) : 0;
    const hours = match[3] ? Number(match[3]) : 0;
    const minutes = Number(match[4]);
    const seconds = Number(match[5]);
    const lstartMs = Date.parse(`${match[6]} UTC`);
    const command = match[7] ?? "";
    if (!Number.isFinite(lstartMs)) {
      if (BROWSER_OR_CLEANUP_HINT.test(line)) return null;
      continue;
    }
    parsedLines++;
    const elapsedMs = (((days * 24 + hours) * 60 + minutes) * 60 + seconds) * 1000;
    const etimeStartMs = nowMs - elapsedMs;
    if (command.includes(CLEANUP_HELPER_FLAG)) {
      const suffixMatch = CLEANUP_SUFFIX_PATTERN.exec(command);
      if (!suffixMatch) return null;
      activeCleanupSuffixes.add(suffixMatch[1]);
    }
    for (const bundle of MANAGED_CLONE_BUNDLES) {
      if (bundle.processPattern.test(command)) {
        liveBrowsersByBundle.get(bundle.dirName).push({ lstartMs, etimeStartMs });
      }
    }
  }
  return parsedLines > 0 ? { liveBrowsersByBundle, activeCleanupSuffixes } : null;
}

function isCloneProtected(stats, suffix, liveStarts, activeCleanupSuffixes, nowMs, minAgeMs) {
  if (activeCleanupSuffixes.has(suffix)) return true;
  const timestamps = [stats.birthtimeMs, stats.mtimeMs].filter(ts => Number.isFinite(ts) && ts > 0);
  if (timestamps.length === 0) return true;
  for (const ts of timestamps) {
    if (nowMs - ts < minAgeMs) return true;
    for (const { lstartMs, etimeStartMs } of liveStarts) {
      if (ts >= lstartMs - LIVE_START_BEFORE_MS && ts <= lstartMs + LIVE_START_AFTER_MS) return true;
      if (ts >= etimeStartMs - LIVE_START_BEFORE_MS && ts <= etimeStartMs + LIVE_START_AFTER_MS) return true;
    }
  }
  return false;
}

async function isRealDirectory(targetPath) {
  try {
    const stats = await lstat(targetPath);
    return stats.isDirectory() && !stats.isSymbolicLink() ? stats : null;
  } catch {
    return null;
  }
}

// Fail-closed cleanup for orphaned macOS Chrome/Chromium code_sign_clone.<6-char> directories
// left behind in /var/folders/.../X/ by prior killed/crashed runs. Never deletes a clone that
// is recent, currently being cleaned by Chromium's helper, or within any live browser's start window.
// Total foreground time across discovery, ps, and removal is strictly bounded by deadlineMs.
export async function pruneOrphanedCodeSignClones({
  platform = process.platform,
  environment = process.env,
  translocationDir,
  now = Date.now,
  minAgeMs = DEFAULT_MIN_AGE_MS,
  deadlineMs = DEFAULT_DEADLINE_MS,
  runCommand = defaultRunCommand,
  removeEntry = defaultRemoveEntry,
} = {}) {
  if (platform !== "darwin") return { removed: 0, kept: 0, timedOut: false };
  const safeMinAgeMs = Number.isFinite(minAgeMs) && minAgeMs >= 0 ? minAgeMs : DEFAULT_MIN_AGE_MS;
  const safeDeadlineMs = Number.isFinite(deadlineMs)
    ? Math.min(deadlineMs, 2_147_483_647)
    : DEFAULT_DEADLINE_MS;
  const startedAt = now();
  const remainingMs = () => Math.max(0, safeDeadlineMs - (now() - startedAt));
  if (remainingMs() <= 0) return { removed: 0, kept: 0, timedOut: true };

  let expired = false;
  let removed = 0;
  let kept = 0;
  let totalCandidates = 0;
  let timer = null;

  const deadlinePromise = new Promise(resolve => {
    timer = setTimeout(() => {
      expired = true;
      resolve({ removed, kept: Math.max(kept, totalCandidates - removed), timedOut: true });
    }, remainingMs());
  });

  const work = (async () => {
    const rawXDir = translocationDir ?? await resolveTranslocationDir(environment, runCommand, remainingMs);
    const xDir = typeof rawXDir === "string" && !rawXDir.includes("\0") && !rawXDir.split("/").includes("..")
      ? rawXDir
      : null;
    if (expired || remainingMs() <= 0) return { removed, kept, timedOut: true };
    if (!xDir || !(await isRealDirectory(xDir))) return { removed: 0, kept: 0, timedOut: false };

    const candidatesList = [];
    for (const bundle of MANAGED_CLONE_BUNDLES) {
      if (expired || remainingMs() <= 0) return { removed, kept: candidatesList.length, timedOut: true };
      const bundleDir = path.join(xDir, bundle.dirName);
      if (!(await isRealDirectory(bundleDir))) continue;
      let entries;
      try { entries = await readdir(bundleDir); } catch { continue; }
      for (const entryName of entries) {
        if (expired || remainingMs() <= 0) return { removed, kept: candidatesList.length, timedOut: true };
        const match = CLONE_ENTRY_PATTERN.exec(entryName);
        if (!match) continue;
        const entryPath = path.join(bundleDir, entryName);
        if (path.dirname(entryPath) !== bundleDir) continue;
        const stats = await isRealDirectory(entryPath);
        if (!stats) continue;
        candidatesList.push({ bundleDir, bundleName: bundle.dirName, entryPath, suffix: match[1], stats });
      }
    }
    totalCandidates = candidatesList.length;
    if (candidatesList.length === 0) return { removed: 0, kept: 0, timedOut: false };
    const psBudget = remainingMs();
    if (expired || psBudget <= 0) return { removed, kept: candidatesList.length, timedOut: true };

    let psResult;
    try {
      psResult = await runCommand("/bin/ps", ["-ww", "-axo", "pid=,etime=,lstart=,command="], {
        env: { ...environment, TZ: "UTC", LC_ALL: "C" },
        timeout: Math.max(1, Math.min(3000, psBudget)),
        maxBuffer: 16 * 1024 * 1024,
      });
    } catch {
      return { removed: 0, kept: candidatesList.length, timedOut: expired || remainingMs() <= 0 };
    }
    if (expired || remainingMs() <= 0) return { removed, kept: candidatesList.length, timedOut: true };

    const snapshotNow = now();
    const parsed = parsePsProcesses(psResult?.stdout, snapshotNow);
    if (!parsed) return { removed: 0, kept: candidatesList.length, timedOut: false };

    for (const candidate of candidatesList) {
      if (expired || remainingMs() <= 0) {
        return { removed, kept: Math.max(kept, candidatesList.length - removed), timedOut: true };
      }
      const liveStarts = parsed.liveBrowsersByBundle.get(candidate.bundleName) ?? [];
      if (isCloneProtected(candidate.stats, candidate.suffix, liveStarts, parsed.activeCleanupSuffixes, snapshotNow, safeMinAgeMs)) {
        kept++;
        continue;
      }
      if (expired || remainingMs() <= 0) {
        return { removed, kept: Math.max(kept, candidatesList.length - removed), timedOut: true };
      }
      if (!(await isRealDirectory(candidate.entryPath))) {
        kept++;
        continue;
      }
      if (expired || remainingMs() <= 0) {
        return { removed, kept: Math.max(kept, candidatesList.length - removed), timedOut: true };
      }
      try {
        await removeEntry(candidate.entryPath);
        removed++;
      } catch {
        kept++;
      }
    }
    return { removed, kept, timedOut: false };
  })();

  // Swallow late rejections if the deadline wins while a slow operation settles in the background.
  work.catch(() => {});

  try {
    return await Promise.race([work, deadlinePromise]);
  } finally {
    clearTimeout(timer);
  }
}

const PS_LSTART_COMM_PATTERN = /^\s*(\d+)\s+([A-Z][a-z]{2}\s+[A-Z][a-z]{2}\s+\d{1,2}\s+\d{2}:\d{2}:\d{2}\s+\d{4})\s+(.+?)\s*$/;

// Row 2647: detect an active macOS Keychain authorization prompt (SecurityAgent) when CDP
// times out on a live browser, without touching TCC-gated APIs or running on non-macOS hosts.
// When startedAfterMs or chromePid is provided (pre-CDP startup), only a SecurityAgent started
// at or after our Chrome's launch second counts as ours; older/lingering agents never do.
export async function isKeychainPromptWaiting({
  platform = process.platform,
  environment = process.env,
  timeoutMs = 1500,
  runCommand = defaultRunCommand,
  startedAfterMs = null,
  chromePid = null,
} = {}) {
  if (platform !== "darwin") return false;
  const safeTimeoutMs = Number.isFinite(timeoutMs) && timeoutMs > 0 ? Math.min(timeoutMs, 5000) : 1500;
  const filterByStart = Number.isFinite(startedAfterMs) || Number.isSafeInteger(chromePid);
  try {
    const result = await runCommand("/bin/ps", ["-axo", filterByStart ? "pid=,lstart=,comm=" : "comm="], {
      env: { ...environment, LC_ALL: "C" },
      timeout: safeTimeoutMs,
      maxBuffer: 4 * 1024 * 1024,
    });
    const stdout = typeof result?.stdout === "string" ? result.stdout : "";
    if (!filterByStart) {
      return stdout.split(/\r?\n/).some(line => SECURITY_AGENT_COMM_PATTERN.test(line.trim()));
    }
    let chromeStartMs = null;
    const agentStarts = [];
    for (const rawLine of stdout.split(/\r?\n/)) {
      const match = PS_LSTART_COMM_PATTERN.exec(rawLine);
      if (!match) continue;
      const pid = Number(match[1]);
      const startMs = Date.parse(match[2]);
      if (!Number.isFinite(startMs)) continue;
      if (Number.isSafeInteger(chromePid) && pid === chromePid) chromeStartMs = startMs;
      if (SECURITY_AGENT_COMM_PATTERN.test(match[3].trim())) agentStarts.push(startMs);
    }
    const thresholdMs = chromeStartMs ?? (Number.isFinite(startedAfterMs) ? Math.floor(startedAfterMs / 1000) * 1000 : null);
    if (thresholdMs === null) return false;
    return agentStarts.some(startMs => startMs >= thresholdMs);
  } catch {
    return false;
  }
}

export function macosKeychainWaitingMessage(machineName) {
  const who = typeof machineName === "string" && machineName.trim() ? machineName.trim() : "That Mac";
  return `${who} is showing a keychain question on its own screen. Answer it there and this page opens by itself.`;
}

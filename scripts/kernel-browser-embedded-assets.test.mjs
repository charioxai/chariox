// MP-08 / MP-10 / MP-11: the native browser must boot without a source checkout.
import test from "node:test";
import assert from "node:assert/strict";
import { readFile, mkdtemp, mkdir, writeFile, rm, copyFile, chmod } from "node:fs/promises";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { checkEmbeddedKernelBrowserAssets } from "./check-kernel-browser-embedded-assets.mjs";

const exec = promisify(execFile);
const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const source = fileURLToPath(new URL("../apps/kernel/src/runtime/kernel_browser_assets.rs", import.meta.url));

test("MP-08/MP-09/MP-10/MP-11 embedded upload storage runs without a source checkout", async () => {
  const inventory = await readFile(source, "utf8");
  const assets = [...inventory.matchAll(/"([^"/]+\.(?:mjs|py))",\s*include_bytes!\("([^"]+)"\)/g)];
  const directory = await mkdtemp(path.join(tmpdir(), "chariox-embedded-upload-"));
  try {
    for (const [, name, relative] of assets) {
      await writeFile(path.join(directory, name), await readFile(path.resolve(path.dirname(source), relative)));
    }
    const { stdout } = await exec("python3", ["-c",
      'import subprocess,sys; subprocess.run([sys.executable, sys.argv[1], sys.argv[2]], input=b\'{"action":"reap"}\', check=True)',
      path.join(directory, "browser-upload-store.py"), path.join(directory, "uploads")],
    { cwd: directory, env: { ...process.env, CHARIOX_BROWSER_LIFECYCLE_ROOT: path.join(directory, "lifetimes") } });
    assert.equal(stdout.trim(), "null");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("MP-08/MP-10/MP-11 embedded host imports all controller dependencies outside the checkout", async () => {
  const inventory = await readFile(source, "utf8");
  const assets = [...inventory.matchAll(/"([^"/]+\.(?:mjs|py))",\s*include_bytes!\("([^"]+)"\)/g)];
  assert(assets.length > 0, "native asset inventory must be present");
  const directory = await mkdtemp(path.join(tmpdir(), "chariox-embedded-browser-"));
  try {
    for (const [, name, relative] of assets) {
      await writeFile(path.join(directory, name), await readFile(path.resolve(path.dirname(source), relative)));
    }
    // Import the real host from only its embedded files. This catches omitted
    // transitive modules before Chrome starts, without launching a fixture browser.
    await exec(process.execPath, ["--input-type=module", "-e", "await import(process.argv[1])",
      path.join(directory, "kernel-browser-host.mjs")], { cwd: directory });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});


test("MP-08/MP-10/MP-11 mirror host imports without optional WebCodecs and compositor modules", async () => {
  const inventory = await readFile(source, "utf8");
  const assets = [...inventory.matchAll(/"([^"/]+\.(?:mjs|py))",\s*include_bytes!\("([^"]+)"\)/g)];
  // Visible-page fallback shares the native capture and display modules.
  const video = new Set(["kernel-browser-webcodecs.mjs", "kernel-browser-compositor.mjs"]);
  const directory = await mkdtemp(path.join(tmpdir(), "chariox-mirror-only-"));
  try {
    for (const [, name, relative] of assets) {
      if (!video.has(name)) await writeFile(path.join(directory, name), await readFile(path.resolve(path.dirname(source), relative)));
    }
    await exec(process.execPath, ["--input-type=module", "-e", "await import(process.argv[1])",
      path.join(directory, "kernel-browser-host.mjs")], { cwd: directory,
      env: {...process.env, CHARIOX_KERNEL_BROWSER_MIRROR: "1", CHARIOX_KERNEL_BROWSER_DISPLAY: "0"} });
  } finally { await rm(directory, { recursive: true, force: true }); }
});

test("OTA release check passes on complete commit and rejects missing embedded browser assets", async () => {
  const working = checkEmbeddedKernelBrowserAssets({ repo: repoRoot });
  assert(working.assetCount > 0);

  const fixture = await mkdtemp(path.join(tmpdir(), "chariox-ota-assets-gate-"));
  const gitEnv = {
    ...process.env,
    GIT_AUTHOR_NAME: "Test",
    GIT_AUTHOR_EMAIL: "test@example.com",
    GIT_COMMITTER_NAME: "Test",
    GIT_COMMITTER_EMAIL: "test@example.com",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
  };
  try {
    await mkdir(path.join(fixture, "apps/kernel/src/runtime"), { recursive: true });
    await mkdir(path.join(fixture, "apps/kernel/slice-linux-docker/docker"), { recursive: true });
    await mkdir(path.join(fixture, "devices/oneplus6"), { recursive: true });
    await mkdir(path.join(fixture, "scripts"), { recursive: true });
    await copyFile(
      path.join(repoRoot, "devices/oneplus6/pack-bundle.sh"),
      path.join(fixture, "devices/oneplus6/pack-bundle.sh"),
    );
    await chmod(path.join(fixture, "devices/oneplus6/pack-bundle.sh"), 0o755);
    await copyFile(
      path.join(repoRoot, "scripts/check-kernel-browser-embedded-assets.mjs"),
      path.join(fixture, "scripts/check-kernel-browser-embedded-assets.mjs"),
    );
    await writeFile(
      path.join(fixture, "apps/kernel/slice-linux-docker/docker/kernel-browser-audio.mjs"),
      "export const audioReady = true;\n",
    );
    await writeFile(
      path.join(fixture, "apps/kernel/slice-linux-docker/docker/kernel-browser-host.mjs"),
      'import { audioReady } from "./kernel-browser-audio.mjs";\nexport const ready = audioReady;\n',
    );
    await writeFile(
      path.join(fixture, "apps/kernel/src/runtime/kernel_browser_assets.rs"),
      'const ASSETS: &[(&str, &[u8])] = &[\n    ("kernel-browser-host.mjs", include_bytes!("../../slice-linux-docker/docker/kernel-browser-host.mjs")),\n];\n',
    );
    await exec("git", ["init", "-q"], { cwd: fixture, env: gitEnv });
    await exec("git", ["add", "."], { cwd: fixture, env: gitEnv });
    await exec("git", ["commit", "-q", "-m", "missing embedded asset"], { cwd: fixture, env: gitEnv });
    const brokenRev = (await exec("git", ["rev-parse", "HEAD"], { cwd: fixture, env: gitEnv })).stdout.trim();

    assert.throws(
      () => checkEmbeddedKernelBrowserAssets({ repo: fixture, rev: brokenRev }),
      /kernel-browser-host\.mjs imports missing kernel-browser-audio\.mjs/,
    );

    const outDir = path.join(fixture, "out");
    await assert.rejects(
      exec(
        "bash",
        [
          path.join(fixture, "devices/oneplus6/pack-bundle.sh"),
          "--rev", brokenRev,
          "--binaries", path.join(fixture, "bin"),
          "--codecs", path.join(fixture, "codecs"),
          "--call-audio", path.join(fixture, "call-audio"),
          "--out", outDir,
        ],
        { cwd: fixture, env: gitEnv },
      ),
      (error) => {
        assert.equal(error.code, 1);
        assert.match(error.stderr, /kernel-browser-audio\.mjs/);
        assert.match(error.stderr, /incomplete embedded browser controller assets/);
        return true;
      },
    );

    await writeFile(
      path.join(fixture, "apps/kernel/src/runtime/kernel_browser_assets.rs"),
      'const ASSETS: &[(&str, &[u8])] = &[\n' +
        '    ("kernel-browser-host.mjs", include_bytes!("../../slice-linux-docker/docker/kernel-browser-host.mjs")),\n' +
        '    ("kernel-browser-audio.mjs", include_bytes!("../../slice-linux-docker/docker/kernel-browser-audio.mjs")),\n' +
        '];\n',
    );
    await exec("git", ["add", "apps/kernel/src/runtime/kernel_browser_assets.rs"], { cwd: fixture, env: gitEnv });
    await exec("git", ["commit", "-q", "-m", "embed audio asset"], { cwd: fixture, env: gitEnv });
    const fixedRev = (await exec("git", ["rev-parse", "HEAD"], { cwd: fixture, env: gitEnv })).stdout.trim();

    const ok = checkEmbeddedKernelBrowserAssets({ repo: fixture, rev: fixedRev });
    assert.equal(ok.assetCount, 2);
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
});

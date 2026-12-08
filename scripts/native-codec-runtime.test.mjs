// MP-08/MP-10: bundled FFmpeg/OpenH264 libraries load strictly from the release directory,
// never from host library search paths, and the codec probe reports loaded paths and versions.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const source = fileURLToPath(new URL('../apps/kernel/src/display_native/', import.meta.url));
const includePaths = (process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE ?? '')
  .split(path.delimiter)
  .filter(Boolean);
const includeFlags = includePaths.flatMap((dir) => ['-I', dir]);

async function compileProbe(root, dest) {
  const probe = path.join(root, 'probe.c');
  await writeFile(probe, `
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
const char *cx_codec_decoder_library(void);
const char *cx_codec_probe_report(void);
int cx_codec_probe_status(void);
int cx_codec_available(void);
void *__real_dlopen(const char *, int);
void *__wrap_dlopen(const char *name, int flags) {
    if (name && !strchr(name, '/') && (!strncmp(name, "libavcodec.so.", 14) || !strncmp(name, "libavutil.so.", 13) || !strncmp(name, "libopenh264.so.", 15))) {
        fprintf(stderr, "FORBIDDEN_HOST_DLOPEN:%s\\n", name);
        return NULL;
    }
    return __real_dlopen(name, flags);
}
int main(void) {
    int status = cx_codec_probe_status();
    int ok = cx_codec_available();
    printf("status=%d\\n", status);
    printf("decoder=%s\\n", cx_codec_decoder_library());
    printf("report=%s\\n", cx_codec_probe_report());
    return ok ? 0 : 1;
}
`);
  await mkdir(path.dirname(dest), { recursive: true });
  const compile = spawnSync('cc', [
    '-O2',
    ...includeFlags,
    path.join(source, 'codec.c'),
    path.join(source, 'openh264.c'),
    probe,
    '-Wl,--wrap=dlopen',
    '-lyuv',
    '-ldl',
    '-pthread',
    '-lm',
    '-o',
    dest,
  ], { encoding: 'utf8' });
  assert.equal(compile.status, 0, compile.stderr);
}

test('missing bundled FFmpeg refuses host sonames and names the exact missing release file', { skip: process.platform !== 'linux' || !process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE }, async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-codec-runtime-'));
  try {
    const binary = path.join(root, 'release', 'bin', 'probe');
    await compileProbe(root, binary);
    const expectedCodecDir = path.join(root, 'release', 'lib', 'chariox', 'display-codecs');
    const env = { ...process.env };
    delete env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
    delete env.CHARIOX_BROWSER_DISPLAY_OPENH264;
    delete env.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER;
    const run = spawnSync(binary, [], { encoding: 'utf8', env });
    assert.equal(run.status, 1, run.stdout + run.stderr);
    assert.match(run.stdout, /^status=2$/m, `expected incompatible probe status=2:\n${run.stdout}`);
    assert.doesNotMatch(run.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert.match(run.stderr, /native codec unavailable/);
    assert.match(run.stderr, /missing bundled release library/);
    assert(run.stderr.includes(expectedCodecDir), `expected ${expectedCodecDir} in stderr:\n${run.stderr}`);
    assert.match(run.stderr, /libavutil\.so\.\d+/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('bundled FFmpeg loads strictly from the release layout and reports loaded paths and versions', { skip: process.platform !== 'linux' || !process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE || !process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR }, async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-codec-bundled-'));
  try {
    const binary = path.join(root, 'release', 'bin', 'probe');
    await compileProbe(root, binary);
    const codecDir = path.join(root, 'release', 'lib', 'chariox', 'display-codecs');
    await mkdir(codecDir, { recursive: true });
    const srcCodecDir = process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
    await copyFile(path.join(srcCodecDir, 'libavutil.so.59'), path.join(codecDir, 'libavutil.so.59'));

    // With only libavutil present, missing libavcodec must fail naming the exact release path.
    const baseEnv = { ...process.env };
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_OPENH264;
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER;
    const missingAvcodec = spawnSync(binary, [], { encoding: 'utf8', env: baseEnv });
    assert.equal(missingAvcodec.status, 1, missingAvcodec.stdout + missingAvcodec.stderr);
    assert.match(missingAvcodec.stdout, /^status=2$/m, `expected incompatible probe status=2:\n${missingAvcodec.stdout}`);
    assert.doesNotMatch(missingAvcodec.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert(missingAvcodec.stderr.includes(path.join(codecDir, 'libavcodec.so.61')), missingAvcodec.stderr);

    // With both bundled FFmpeg libs present, missing OpenH264 must never dlopen bare host soname and reports status=1 (installable, not incompatible).
    await copyFile(path.join(srcCodecDir, 'libavcodec.so.61'), path.join(codecDir, 'libavcodec.so.61'));
    const missingOpenh264 = spawnSync(binary, [], { encoding: 'utf8', env: baseEnv });
    assert.equal(missingOpenh264.status, 1, missingOpenh264.stdout + missingOpenh264.stderr);
    assert.match(missingOpenh264.stdout, /^status=1$/m, `expected installable probe status=1:\n${missingOpenh264.stdout}`);
    assert.doesNotMatch(missingOpenh264.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert(missingOpenh264.stderr.includes(path.join(codecDir, 'libopenh264.so.8')), missingOpenh264.stderr);
    assert(missingOpenh264.stdout.includes(`decoder=${path.join(codecDir, 'libavcodec.so.61')} (61.`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes(`util=${path.join(codecDir, 'libavutil.so.59')} (59.`), missingOpenh264.stdout);

    // With x264 opt-in or OpenH264 provided, the probe succeeds and prints loaded library paths + versions.
    const run = spawnSync(binary, [], {
      encoding: 'utf8',
      env: process.env.CHARIOX_BROWSER_DISPLAY_OPENH264
        ? { ...baseEnv, CHARIOX_BROWSER_DISPLAY_OPENH264: process.env.CHARIOX_BROWSER_DISPLAY_OPENH264 }
        : { ...baseEnv, CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER: 'libx264' },
    });
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.match(run.stdout, /^status=0$/m, `expected ready probe status=0:\n${run.stdout}`);
    assert.doesNotMatch(run.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert(run.stdout.includes(`decoder=${path.join(codecDir, 'libavcodec.so.61')} (61.`), run.stdout);
    assert(run.stdout.includes(`util=${path.join(codecDir, 'libavutil.so.59')} (59.`), run.stdout);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

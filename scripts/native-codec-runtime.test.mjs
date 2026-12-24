// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10: bundled FFmpeg/VAAPI/OpenH264 libraries load strictly from the release directory,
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
const libraryPaths = (process.env.CHARIOX_NATIVE_DISPLAY_LIB ?? '')
  .split(path.delimiter)
  .filter(Boolean);
const libraryFlags = libraryPaths.flatMap((dir) => ['-L', dir]);

async function compileProbe(root, dest) {
  const probe = path.join(root, 'probe.c');
  await writeFile(probe, `
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
struct Codec;
const char *cx_codec_decoder_library(void);
const char *cx_codec_probe_report(void);
int cx_codec_probe_status(void);
int cx_codec_available(void);
int cx_codec_vaapi_encoder_available(void);
int cx_codec_v4l2m2m_encoder_available(void);
struct Codec *cx_codec_open(int width, int height, int bitrate, int row_count, int reduced);
int cx_codec_backend(struct Codec *c);
int cx_codec_hardware_backend(struct Codec *c);
const char *cx_codec_diagnostic(struct Codec *c);
void cx_codec_close(struct Codec *c);
void *__real_dlopen(const char *, int);
void *__wrap_dlopen(const char *name, int flags) {
    if (name && !strchr(name, '/') && (
        !strncmp(name, "libavcodec.so.", 14) ||
        !strncmp(name, "libavutil.so.", 13) ||
        !strncmp(name, "libva.so.", 9) ||
        !strncmp(name, "libva-drm.so.", 13) ||
        !strncmp(name, "libdrm.so.", 10) ||
        !strncmp(name, "libopenh264.so.", 15)
    )) {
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
    printf("vaapi_encoder=%d\\n", cx_codec_vaapi_encoder_available());
    printf("v4l2m2m_encoder=%d\\n", cx_codec_v4l2m2m_encoder_available());
    printf("report=%s\\n", cx_codec_probe_report());
    if (ok && getenv("CHARIOX_PROBE_EXERCISE_OPEN")) {
        struct Codec *c = cx_codec_open(320, 240, 800000, 1, 0);
        if (!c) {
            fprintf(stderr, "cx_codec_open failed\\n");
            return 2;
        }
        printf("backend=%d\\n", cx_codec_backend(c));
        printf("hw_backend=%d\\n", cx_codec_hardware_backend(c));
        printf("diagnostic=%s\\n", cx_codec_diagnostic(c));
        cx_codec_close(c);
    }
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
    ...libraryFlags,
    '-lyuv',
    '-ldl',
    '-pthread',
    '-lm',
    '-o',
    dest,
  ], { encoding: 'utf8' });
  assert.equal(compile.status, 0, compile.stderr);
}

test('missing bundled FFmpeg/VAAPI refuses host sonames and names the exact missing release file', { skip: process.platform !== 'linux' || !process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE }, async () => {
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
    assert.match(run.stderr, /libdrm\.so\.2/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('bundled FFmpeg and VAAPI libraries load strictly from the release layout and expose h264_vaapi', { skip: process.platform !== 'linux' || !process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE || !process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR }, async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-codec-bundled-'));
  try {
    const binary = path.join(root, 'release', 'bin', 'probe');
    await compileProbe(root, binary);
    const codecDir = path.join(root, 'release', 'lib', 'chariox', 'display-codecs');
    await mkdir(codecDir, { recursive: true });
    const srcCodecDir = process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
    const baseEnv = { ...process.env };
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_OPENH264;
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER;
    delete baseEnv.CHARIOX_BROWSER_DISPLAY_SOFTWARE;

    // Adding libraries in strict dependency order: each missing bundled file must fail
    // with status=2 naming the exact release path, never resolving host libdrm/libva/libav*.
    const orderedLibs = [
      'libdrm.so.2',
      'libva.so.2',
      'libva-drm.so.2',
      'libavutil.so.59',
      'libavcodec.so.61',
    ];
    for (let i = 0; i < orderedLibs.length; i++) {
      const missing = orderedLibs[i];
      const stepRun = spawnSync(binary, [], { encoding: 'utf8', env: baseEnv });
      assert.equal(stepRun.status, 1, `${missing}: ${stepRun.stdout}${stepRun.stderr}`);
      assert.match(stepRun.stdout, /^status=2$/m, `${missing}: expected incompatible probe status=2:\n${stepRun.stdout}`);
      assert.doesNotMatch(stepRun.stderr, /FORBIDDEN_HOST_DLOPEN/);
      assert(stepRun.stderr.includes(path.join(codecDir, missing)), `${missing}: ${stepRun.stderr}`);
      await copyFile(path.join(srcCodecDir, missing), path.join(codecDir, missing));
    }

    // With all 5 bundled FFmpeg+VAAPI libs present, missing OpenH264 must never dlopen bare host soname and reports status=1 (installable, not incompatible).
    const missingOpenh264 = spawnSync(binary, [], { encoding: 'utf8', env: baseEnv });
    assert.equal(missingOpenh264.status, 1, missingOpenh264.stdout + missingOpenh264.stderr);
    assert.match(missingOpenh264.stdout, /^status=1$/m, `expected installable probe status=1:\n${missingOpenh264.stdout}`);
    assert.match(missingOpenh264.stdout, /^vaapi_encoder=1$/m, `expected bundled h264_vaapi encoder:\n${missingOpenh264.stdout}`);
    assert.match(missingOpenh264.stdout, /^v4l2m2m_encoder=1$/m, `expected bundled h264_v4l2m2m encoder:\n${missingOpenh264.stdout}`);
    assert.doesNotMatch(missingOpenh264.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert(missingOpenh264.stderr.includes(path.join(codecDir, 'libopenh264.so.8')), missingOpenh264.stderr);
    assert(missingOpenh264.stdout.includes(`decoder=${path.join(codecDir, 'libavcodec.so.61')} (61.`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes(`util=${path.join(codecDir, 'libavutil.so.59')} (59.`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes(`va=${path.join(codecDir, 'libva.so.2')}`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes(`va_drm=${path.join(codecDir, 'libva-drm.so.2')}`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes(`drm=${path.join(codecDir, 'libdrm.so.2')}`), missingOpenh264.stdout);
    assert(missingOpenh264.stdout.includes('hw=h264_vaapi,h264_v4l2m2m'), missingOpenh264.stdout);

    // With x264 opt-in or OpenH264 provided, the probe succeeds, exposes h264_vaapi,
    // and cx_codec_open either opens VAAPI hardware (backend=1) or cleanly falls back (backend=2) with diagnostics.
    const run = spawnSync(binary, [], {
      encoding: 'utf8',
      env: {
        ...baseEnv,
        CHARIOX_PROBE_EXERCISE_OPEN: '1',
        ...(process.env.CHARIOX_BROWSER_DISPLAY_OPENH264
          ? { CHARIOX_BROWSER_DISPLAY_OPENH264: process.env.CHARIOX_BROWSER_DISPLAY_OPENH264 }
          : { CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER: 'libx264' }),
      },
    });
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.match(run.stdout, /^status=0$/m, `expected ready probe status=0:\n${run.stdout}`);
    assert.match(run.stdout, /^vaapi_encoder=1$/m, run.stdout);
    assert.match(run.stdout, /^v4l2m2m_encoder=1$/m, run.stdout);
    assert.match(run.stdout, /^backend=[12]$/m, `expected hardware(1) or fallback(2):\n${run.stdout}`);
    assert.match(run.stdout, /^hw_backend=[012]$/m, run.stdout);
    assert.doesNotMatch(run.stderr, /FORBIDDEN_HOST_DLOPEN/);
    assert(run.stdout.includes(`decoder=${path.join(codecDir, 'libavcodec.so.61')} (61.`), run.stdout);
    assert(run.stdout.includes(`util=${path.join(codecDir, 'libavutil.so.59')} (59.`), run.stdout);
    assert(run.stdout.includes(`va=${path.join(codecDir, 'libva.so.2')}`), run.stdout);
    assert(run.stdout.includes(`va_drm=${path.join(codecDir, 'libva-drm.so.2')}`), run.stdout);
    assert(run.stdout.includes(`drm=${path.join(codecDir, 'libdrm.so.2')}`), run.stdout);
    assert(run.stdout.includes('hw=h264_vaapi,h264_v4l2m2m'), run.stdout);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

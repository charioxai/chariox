// MP-08 / MP-09 / MP-10 / MP-11: real boot packager, real authenticated boot installer, real WASM worker.
import { execFileSync } from 'node:child_process';
import { generateKeyPairSync } from 'node:crypto';
import { chmod, copyFile, mkdir, readFile, readlink, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { installBootRelease } from '../../../../deploy/runtime-release/boot-release.mjs';
import { createMinimalLinuxElfFixture } from '../../../../scripts/lib/linux-elf-fixture.mjs';

const [root, worker] = process.argv.slice(2);
const sourceRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../../..');
const put = async (path, bytes, mode = 0o755) => { await mkdir(dirname(path), { recursive: true }); await writeFile(path, bytes); await chmod(path, mode); };
const inputs = join(root, 'inputs');
// The packager accepts only Linux ELF executables and codec libraries.
for (const name of ['chariox-kernel', 'chariox-managed-bootstrap', 'chariox-relay', 'chariox-app-package', 'chariox-app-node-worker'])
  await put(join(inputs, name), createMinimalLinuxElfFixture('linux-x64', 'executable', name));
for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2'])
  await put(join(inputs, name), createMinimalLinuxElfFixture('linux-x64', 'codec', name), 0o644);
await put(join(inputs, 'COPYING.LGPLv2.1'), 'GNU LESSER GENERAL PUBLIC LICENSE Version 2.1\n', 0o644);
await put(join(inputs, 'COPYING.VAAPI-MIT'), 'VAAPI MIT licence\n', 0o644);
await put(join(inputs, 'FFMPEG-NOTICE.txt'), 'FFmpeg 7.1.6 notice\n', 0o644);
await put(join(inputs, 'workflow-publication-main.mjs'), 'export {};\n', 0o644);
await put(join(inputs, 'agent-trigger-main.mjs'), 'export {};\n', 0o644);
for (const app of ['calendar', 'mail']) {
  await put(join(inputs, `builtin-apps/com.chariox.${app}.chariox-app`), `${app} app\n`, 0o644);
  await put(join(inputs, `builtin-apps/com.chariox.${app}.publisher.json`), '{}\n', 0o644);
}
await copyFile(worker, join(inputs, 'chariox-app-wasm-worker'));
const { privateKey, publicKey } = generateKeyPairSync('ed25519');
await put(join(inputs, 'signing-key.pem'), privateKey.export({ type: 'pkcs8', format: 'pem' }), 0o600);
const source = join(root, 'source');
await mkdir(source);
for (const name of ['LICENSE', 'THIRD_PARTY_LICENSES.md']) await copyFile(join(sourceRoot, name), join(source, name));
for (const args of [['init', '-q'], ['add', '.'], ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', 'commit', '-qm', 'source']])
  execFileSync('git', ['-C', source, ...args]);
const output = join(root, 'release');
const packaged = JSON.parse(execFileSync('node', [join(sourceRoot, 'scripts/package-runtime-release.mjs'),
  '--enrollment-observer', join(inputs, 'chariox-managed-bootstrap'), '--bootstrap-unit', join(inputs, 'chariox-managed-bootstrap'),
  '--kernel', join(inputs, 'chariox-kernel'), '--bootstrap', join(inputs, 'chariox-managed-bootstrap'),
  '--app-package', join(inputs, 'chariox-app-package'), '--worker', join(inputs, 'chariox-app-wasm-worker'), '--node-worker', join(inputs, 'chariox-app-node-worker'), '--relay', join(inputs, 'chariox-relay'),
  '--avcodec', join(inputs, 'libavcodec.so.61'), '--avutil', join(inputs, 'libavutil.so.59'),
  '--libva', join(inputs, 'libva.so.2'), '--libva-drm', join(inputs, 'libva-drm.so.2'), '--libdrm', join(inputs, 'libdrm.so.2'),
  '--ffmpeg-license', join(inputs, 'COPYING.LGPLv2.1'), '--vaapi-license', join(inputs, 'COPYING.VAAPI-MIT'), '--ffmpeg-notice', join(inputs, 'FFMPEG-NOTICE.txt'),
  '--workflow-publication-gateway', join(inputs, 'workflow-publication-main.mjs'),
  '--agent-trigger-gateway', join(inputs, 'agent-trigger-main.mjs'),
  '--builtin-apps-dir', join(inputs, 'builtin-apps'),
  '--signing-key', join(inputs, 'signing-key.pem'), '--source', source, '--output', output], { encoding: 'utf8' }));
const image = join(root, 'image');
await put(join(image, 'etc/chariox/boot/release-public-key'), publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64'), 0o644);
const fetcher = async url => {
  const file = join(output, url.pathname.replace('/immutable/', ''));
  return readFile(file).then(bytes => new Response(bytes), () => new Response(null, { status: 404 }));
};
await installBootRelease({ url: 'https://releases.example/immutable/', digest: packaged.digest, root: image, fetcher, activate: async () => {} });
// The kernel resolves its own executable, so the worker must sit beside the release's kernel.
process.stdout.write(join(image, 'usr/lib/chariox', await readlink(join(image, 'usr/lib/chariox/current')), 'usr/local/bin/chariox-app-wasm-worker'));

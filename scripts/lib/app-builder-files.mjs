// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// Paths below share/chariox/app-builder. Only esbuild is native code.
export function appBuilderFiles(platform) {
  const native = `app-sdk-tools/node_modules/@esbuild/${platform}`;
  return {
    executable: `${native}/bin/esbuild`,
    data: [
      'app-sdk-tools/build-node.mjs', 'app-sdk-tools/npm-notices.mjs', 'app-sdk-tools/licenses.py',
      'app-sdk-tools/package.json', 'app-sdk-tools/LICENSE',
      'app-sdk-tools/node_modules/esbuild/package.json', 'app-sdk-tools/node_modules/esbuild/lib/main.js',
      'app-sdk-tools/node_modules/esbuild/LICENSE.md', `${native}/package.json`,
      'app-sdk-js/LICENSE', 'app-sdk-js/package.json',
      ...['core', 'event-routing', 'feed', 'folders', 'harnesses', 'http', 'index', 'node', 'schedules', 'workspace']
        .map(name => `app-sdk-js/src/${name}.js`),
    ],
  };
}

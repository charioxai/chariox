// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import path from 'node:path'
import test from 'node:test'

import { drillKernelEnvironment } from './live-mcp-skill-drill-options.mjs'

test('the drill kernel never opens the home of the person who runs the drill', () => {
  const rootDir = path.join(path.sep, 'tmp', 'drill-run')
  const env = drillKernelEnvironment({
    base: { PATH: '/usr/bin', CHARIOX_HOME: '/home/person/.chariox', CHARIOX_LOG_DIR: '/home/person/logs' },
    rootDir,
    ports: { kernelPort: 1, mcpPort: 2, opencodePort: 3, codexPort: 4 },
    historyDir: path.join(rootDir, 'history'),
  })
  assert.equal(env.PATH, '/usr/bin')
  for (const name of ['CHARIOX_HOME', 'CHARIOX_LOG_DIR', 'CHARIOX_DAEMON_SOCKET', 'CHARIOX_SESSION_HISTORY_DIR']) {
    assert.ok(env[name].startsWith(rootDir + path.sep), `${name} is ${env[name]}`)
  }
  assert.deepEqual(
    [env.CHARIOX_KERNEL_PORT, env.CHARIOX_MCP_PORT, env.CHARIOX_OPENCODE_PORT, env.CHARIOX_CODEX_PORT],
    ['1', '2', '3', '4'],
  )
})

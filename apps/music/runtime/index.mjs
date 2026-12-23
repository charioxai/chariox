// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import path from 'node:path';
import sound from 'chariox:app/device-sound@1.2.0';
import folders from 'chariox:app/folders@1.1.0';
import host from 'chariox:app/host@1.2.0';
import { createMusic } from './music.mjs';

const broker = globalThis[Symbol.for('chariox.app.broker.v1')];
export default createMusic({
  file: path.join(broker.paths.dataDir, 'music.json'),
  sound,
  folders,
  host,
  // The App's own fetch goes through the machine and reaches only the addresses in app.json.
  fetch: globalThis.fetch,
});

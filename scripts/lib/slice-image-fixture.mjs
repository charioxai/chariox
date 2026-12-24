// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The output of `slice-image-archive.mjs export` for a slice build context, with bytes no Docker would load.
import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

import { sliceContextRevision } from '../slice-build-context.mjs';
import { ARCHIVE, DESCRIPTOR, SCHEMA } from '../slice-image-archive.mjs';

export async function writeSliceImageFixture(directory, sliceBuildContext, architecture = 'amd64',
  { archive = Buffer.from(`not a real ${architecture} image\n`), layers = [`sha256:${'1'.repeat(64)}`], relayPeerProtocolVersion = '128' } = {}) {
  const revision = await sliceContextRevision(sliceBuildContext);
  await mkdir(directory, { recursive: true });
  await writeFile(join(directory, ARCHIVE), archive);
  await writeFile(join(directory, DESCRIPTOR), JSON.stringify({
    schema: SCHEMA, architecture, imageId: `sha256:${'c'.repeat(64)}`, tag: `chariox-slice-release:${revision}`,
    runtimeSourceRevision: revision, relayPeerProtocolVersion, rootfsLayers: layers,
    archive: { name: ARCHIVE, size: archive.length, sha256: createHash('sha256').update(archive).digest('hex') },
  }));
  return directory;
}

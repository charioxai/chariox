// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {decryptRelayPayload} from '../../packages/kernel-client/dist/browser-relay-crypto.js';

export async function decryptBrowserImportResponse(privateKey, payload, kernelPublicKey, requestNonce) {
  try {
    if (typeof kernelPublicKey !== 'string' || !kernelPublicKey
        || typeof requestNonce !== 'string' || !/^[A-Za-z0-9+/]{16}$/.test(requestNonce)) throw new Error();
    const envelope = JSON.parse(await decryptRelayPayload(privateKey, payload, kernelPublicKey));
    if (!envelope || typeof envelope !== 'object' || Array.isArray(envelope)
        || envelope.request_nonce !== requestNonce
        || !Object.hasOwn(envelope, 'response')) throw new Error();
    return envelope.response;
  } catch {
    // Neither untrusted transport errors nor decrypted data belong in logs.
    throw new Error('browser import response denied');
  }
}

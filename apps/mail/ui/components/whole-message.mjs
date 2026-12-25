// A long email comes in pieces. What the first answer left out, and how to ask for the next piece of it.
const SECTIONS = {
  to: { next: 'nextToOffset', from: 'toOffset', field: 'to', size: { toLimit: 100 } },
  cc: { next: 'nextCcOffset', from: 'ccOffset', field: 'cc', size: { ccLimit: 100 } },
  files: { next: 'nextAttachmentOffset', from: 'attachmentOffset', field: 'attachments', size: { attachmentLimit: 100 } },
  text: { next: 'nextBodyOffset', from: 'bodyOffset', field: 'textBody', size: { bodyLimit: 128 * 1024 } },
  html: { next: 'nextHtmlOffset', from: 'htmlOffset', field: 'sanitizedHtmlExcerpt', size: { htmlLimit: 96 * 1024 } },
};

export function hasRest(message, sections, upTo = Infinity) {
  return sections.some((name) => message[SECTIONS[name].next] != null && (message[SECTIONS[name].field] ?? '').length < upTo);
}

/** Adds the rest of `sections` to `message`, each up to the length `upTo`. */
export async function fetchRest(callBackend, message, sections, upTo = Infinity) {
  for (const name of sections) {
    const { next, from, field, size } = SECTIONS[name];
    while (hasRest(message, [name], upTo)) {
      const offset = message[next];
      const answer = await callBackend('mail_read', { messageId: message.id, [from]: offset, bodyLimit: 1, htmlLimit: 1, ...size });
      const piece = answer.messages?.[0];
      if (!piece || !(piece[field]?.length > 0)) throw new Error('The rest of the email did not arrive.');
      message[field] = (message[field] ?? (typeof piece[field] === 'string' ? '' : [])).concat(piece[field]);
      message[next] = piece[next] ?? null;
    }
  }
}

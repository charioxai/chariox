import { formatTimestamp } from './utils.mjs';

const TITLES = { queued: 'Waiting', sending: 'Sending', paused_rebind: 'Paused', partial_failure: 'Partly sent', uncertain: 'Not certain', failed: 'Not sent' };

export function sendingTime(ms, now = Date.now()) {
  const sameDay = new Date(ms).toDateString() === new Date(now).toDateString();
  return sameDay ? `today at ${formatTimestamp(ms, 'contextual', now)}` : formatTimestamp(ms, 'full');
}

function answerOf({ error = '' } = {}) {
  const words = String(error)
    .replace(/^.*?(?:rejected|failed): (?=\d{3})/i, '')
    .replace(/^\d{3}[ -]?/, '')
    .replace(/^\d\.\d+\.\d+\s+/, '')
    .replace(/\s+/g, ' ')
    .trim();
  return words ? ` The mail server says: “${words.length > 160 ? `${words.slice(0, 159)}…` : words}”` : '';
}

function names(addresses) {
  return addresses.length > 3 ? `${addresses.slice(0, 2).join(', ')} and ${addresses.length - 2} more` : addresses.join(', ');
}

/** What a person reads about a message on its way out: the answer to a send, or an entry of the Outbox. */
export function describeSending(entry, now = Date.now()) {
  const { status, sendAfterMs = 0, attempts = 0, recipientOutcomes = {} } = entry ?? {};
  const code = entry?.errorCode ?? entry?.lastErrorCode ?? '';
  const title = TITLES[status] ?? '';
  if (status === 'sent' || entry?.sent) return { title: 'Sent', text: 'Message sent' };
  if (status === 'queued' && attempts === 0 && sendAfterMs > now) {
    return { title: 'Scheduled', text: `Goes out ${sendingTime(sendAfterMs, now)}.` };
  }
  if (status === 'sending') return { title, text: 'Is being sent now.' };
  if (status === 'paused_rebind') return { title, text: 'Not sent yet. The account was signed in again since: check it and press Send in the Outbox.' };
  if (status === 'uncertain') return { title, text: 'The connection broke while sending. Look in Sent or ask the recipient before you send it again.' };

  const outcomes = Object.entries(recipientOutcomes);
  const refused = outcomes.filter(([, outcome]) => outcome.status === 'rejected_permanent');
  const later = outcomes.filter(([, outcome]) => outcome.status === 'rejected_retryable');
  const asked = later.find(([, outcome]) => outcome.smtpCode);
  if (status === 'partial_failure') {
    const missing = [...refused, ...later];
    return { title, text: `Not sent to ${names(missing.map(([address]) => address))}. The others have it.${refused.length === 0 ? ' Chariox tries again.' : ''}${answerOf((refused[0] ?? later[0])?.[1])}` };
  }
  if (status === 'failed') {
    if (code === 'EAUTH') return { title, text: 'Not sent. The mail server did not accept the sign-in of this account.' };
    if (refused.some(([, outcome]) => outcome.smtpCode)) {
      return { title, text: `Not sent to ${names(refused.map(([address]) => address))}.${answerOf(refused.find(([, outcome]) => outcome.smtpCode)[1])}` };
    }
    return { title, text: 'Not sent. Check the outgoing server of this account in Settings.' };
  }
  if (asked) return { title, text: `Not sent yet. Chariox tries again.${answerOf(asked[1])}` };
  if (later.length > 0 || attempts > 0) return { title, text: 'Not sent yet. The mail server cannot be reached; Chariox tries again.' };
  return { title, text: 'Goes out as soon as the mail server can be reached.' };
}

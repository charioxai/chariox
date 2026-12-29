// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { key } from './store.mjs';

// Match retries only while a write is unresolved. A successfully acknowledged
// create releases its identity so an identical new event is a separate write.
function signatureFor(event, action, undoId) {
  if (action !== 'create') return key('change', event.id, event.revision);
  if (undoId) return key('undo', undoId);
  return key('create', JSON.stringify([
    event.calendarId, event.title, event.startMs, event.endMs, Boolean(event.allDay),
    event.location, event.notes, [...event.guests].sort(), event.reminderMinutes,
    event.secondReminderMinutes ?? -1, event.travelMinutes ?? 0, event.url ?? '',
    event.repeat ?? '', event.until ?? '', Boolean(event.free),
  ]));
}

export async function writeRemote(store, remote, calendar, action, event, undoing) {
  const undoId = undoing ? store.undo.changeId : null;
  const signature = signatureFor(event, action, undoId);
  const prior = store.pending(signature);
  let current = prior;
  if (prior) {
    // A disconnected client cannot tell whether the provider committed.
    // Read through the normal calendar sync before dispatching any retry.
    if (!prior.matched) {
      await remote.sync(store, calendar);
      current = store.pending(signature);
    }
    if (action !== 'create') {
      if (store.event(event.id)?.revision !== event.revision)
        throw Error('Event changed. Refresh and check your calendar.');
    } else {
      if (prior.undoId) {
        const restored = store.byOperation(calendar.id, prior.operation);
        if (restored) return { updated: restored, signature, recovered: true };
      }
      if (current?.matched) {
        const updated = store.event(current.matched);
        if (updated) return { updated, signature, recovered: true };
        store.finishWrite(signature);
        current = null;
      }
    }
  }
  const reused = Boolean(current);
  const operation =
    current?.operation ??
    store.beginWrite(signature, calendar.id, undoId, action === 'create' ? null : event, event);
  try {
    const updated = await remote.mutate(calendar, action, event, operation);
    return { updated, signature };
  } catch (error) {
    if (
      !reused &&
      !error.committed &&
      (error.notSent || (error.status >= 400 && error.status < 500 && error.status !== 408))
    ) {
      store.finishWrite(signature);
      throw error;
    }
    store.markUncertain(signature);
    store.changed();
    throw Error(error.message + ' The provider may have saved the change. Sync Calendars before retrying.');
  }
}

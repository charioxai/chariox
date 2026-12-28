import path from 'node:path';
import contacts from 'chariox:app/contacts@1.2.0';
import log from 'chariox:app/log@1.0.0';
import notifications from 'chariox:app/notifications@1.0.0';
import schedule from 'chariox:app/schedule@1.0.0';
import tcp from 'chariox:app/tcp@1.2.0';
import { createCalendar } from './calendar.mjs';
import { calendarRequest } from './transport.mjs';
import { remoteCalendars } from './sync.mjs';

const broker = globalThis[Symbol.for('chariox.app.broker.v1')];
export default createCalendar({
  file: path.join(broker.paths.dataDir, 'calendar.sqlite'),
  schedule,
  notifications,
  contacts,
  remote: remoteCalendars(() => tcp.calendarAccounts(), calendarRequest(tcp)),
  warn: () => log.write('warn', 'Calendar reminder delivery failed'),
});

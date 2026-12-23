// What app.json says about Calendar's actions is what a person's switches rest on: this holds it against the code.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';
import { createCalendar } from '../runtime/calendar.mjs';

const json = (file) => JSON.parse(fs.readFileSync(new URL(`../${file}`, import.meta.url), 'utf8'));
const { agentActions } = json('app.json');
const schemas = new Map(json('schemas/tools.json').tools.map((tool) => [tool.name, tool.inputSchema.properties ?? {}]));
const startMs = Date.UTC(2030, 3, 5, 12);
const endMs = startMs + 3600000;

for (const action of agentActions.filter((group) => group.does === 'read').flatMap((group) => group.actions)) {
  test(`${action} only reads, whatever is asked of it`, async (t) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-calendar-facts-'));
    const file = path.join(dir, 'calendar.db');
    const app = createCalendar({
      file,
      now: () => startMs - 1,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    const db = new DatabaseSync(file);
    t.after(async () => {
      db.close();
      await app.lifecycle.shutdown();
      fs.rmSync(dir, { recursive: true, force: true });
    });
    const calendarId = app.tools.calendar_list().calendars[0].id;
    await app.tools.calendar_create({ calendarId, title: 'Dentist', startMs, endMs });
    const everything = () => {
      const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all();
      return Object.fromEntries(tables.map(({ name }) => [name, db.prepare(`SELECT * FROM "${name}"`).all()]));
    };
    const known = { calendarId, startMs, endMs, query: 'Dentist' };
    const input = {};
    for (const [name, schema] of Object.entries(schemas.get(action))) {
      if (schema.type === 'boolean') input[name] = true;
      else if (name in known) input[name] = known[name];
    }
    const before = everything();
    assert.ok(Object.values(before).some((rows) => rows.length > 0));
    await app.tools[action](input);
    assert.deepEqual(everything(), before);
  });
}

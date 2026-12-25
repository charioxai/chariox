import { readFileSync } from 'node:fs';

/** The id of the group an App's manifest puts one of its actions in. */
export function groupOf(name, app = 'calendar') {
  const manifest = JSON.parse(readFileSync(new URL(`../../${app}/app.json`, import.meta.url), 'utf8'));
  return manifest.agentActions.find((group) => group.actions.includes(name))?.id;
}

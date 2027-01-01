# What a Chariox App is

A Chariox App lives on the person’s machine. The person and their agents use the same actions and see the same data. Start by saying what you’re making in one plain sentence. Work in the returned project. Keep the existing work on later edits.

## Make the first useful screen

Give the App its own `displayName` and `icon` in `app.json`. Keep its `appId`. Replace the starter picture with one that fits the wish. In `bundle/ui/view.js` use plain JavaScript to render into #app.

In `bundle/ui/view.css` use Chariox’s typeface and theme colours, including `--chariox-ink` and `--chariox-paper`. Check light and dark, a phone and a wide screen. The builder provides the SDK and HTML. No server, package installation or extra HTML is needed.

## Give every action to people and agents alike

Every control that reads or changes data must call the same named function an agent can use. Await `window.chariox.call` with the function name and an object. The starter accepts `'list'` with an empty object and `'add'` with a `title` string. Both return all entries. Show the returned data and refresh when another agent changes it.

Implement functions in `app.ts` with `defineApp`. Describe each in `bundle/schemas/tools.json` with a short `name`, a plain sentence in `description` and a matching `inputSchema`. In `agentActions` put each function in exactly one group’s `actions`. Give the group a clear name and say whether it reads or changes data.

Give every App a change function so a person or agent can correct a saved entry in one transaction and leave the original entry intact if the change fails.

Keep entries on the person’s machine with `state.get` and `state.transact` as in the starter. Check the version before writing. Load entries again on open, including on another device. Only temporary choices like the selected tab belong in the screen. Use the SDK for notifications, reminders, files and starting agents only when requested and available.

Build the first usable screen before adding more. Check that closing and reopening preserves data. Have another agent try every action by asking, with the screen open.

If your role is coordination only, give the worker this guide. Do not implement directly in that role. Check the worker’s results with turn_overview or workflow get-run.

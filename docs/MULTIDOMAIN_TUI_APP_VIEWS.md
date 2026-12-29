<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# User-domain App text views

## Opening and reading

Run `chariox app open INSTALLATION` to open a user-domain view and print
its view ID. In the TUI, `/app open INSTALLATION` and
`/app view open INSTALLATION` open the same kind of view from the Room list
or an attached session. Neither command takes a session ID.

Use `/app views` to list the owner's instances, `/app view show VIEW` to see
a summary and `/app view close [VIEW]` to close the selected or named instance.
The TUI presents a text summary. Graphical clients render the signed frontend.

## Keyboard and approvals

PgUp and PgDn scroll the summary. Escape returns to the prompt and keeps
the view open. Ctrl+W closes it.

From the prompt, `/app view call METHOD 'JSON'` invokes the selected instance's
App channel directly. It supplies neither an actor nor session: the kernel
uses terminal admission. App errors remain kernel/App decisions.

`/app view approvals` shows the kernel's owner-scoped detached interactions;
`/app view answer INTERACTION CHOICE` answers a current noncritical choice.
Critical approvals require F8 and the existing trusted Chariox passkey popup.
The popup accepts session-less *critical App* prompts only behind the flag,
sends AnswerUserDomainInteraction on the original connection and checks the
matching acknowledgment. Passkeys cannot be supplied through App commands,
accessibility content or the App bridge. Opening the trusted popup hides the
App panel and preserves the prompt draft/focus. Existing Room/access/sudo
popup routing stays on its established path.

## Connection and lifecycle

Each selected/created view captures the concrete admitted kernel client,
not the mutable kernel selector. Reads/actions fail after a kernel switch;
no stale view id or approval proof is sent to the new kernel. Cleanup closes
only instances opened by this client, through their originating clients.
Views selected from the list remain open unless explicitly closed. Opening
failures close a newly allocated instance on its original client.

Escape keeps the kernel instance alive; TUI exit closes its created instances
when the connection is still usable. Disconnection cannot guarantee delivery.
The kernel's explicit-close ephemeral policy has no reconnect grace or restart
restoration: restart ends instances and callers must open again. No agent,
workspace or session ownership is inferred from TUI focus.

## Historical validation of the retired browser projection

Focused Node tests exercise command routing, bound input, owner approval choices,
terminal escapes, kernel switching and native-host refusal. OpenTUI tests cover
flag-off allocation, real terminal key parsing, prompt retention, popup labeling
and switched-kernel proof refusal. Existing Room App/outline and popup suites
are unchanged and rerun.

After building the CLI, run:

```sh
bun apps/cli/scripts/user-app-view-tui-drill.mjs /absolute/external/evidence
```

This drives a real PTY and the production OpenTUI projection/composition,
App slash-command handler and LocalIpcClient against a **synthetic loopback
kernel/App peer**. Nine checks cover session-less list/open/accessibility text,
Tab/type/Enter channel action, direct keyboard call, kernel approval display/
choice, close and absence of Room/session requests. It saves a rendered frame,
terminal transcript, wire requests and results outside the checkout. It does
not claim full-CLI bootstrap, a live daemon, provider, Chromium or real Vault.

The separate real sandboxed `multidomain-host-drill.mjs` validates the production
kernel router, signed App, actual Chromium page bridge and fixed ABI worker,
synthetic approval, Tab/type/Enter App call and accessibility reply, close,
then focused runtime MCP tab access. It exposed and now covers Chromium's need
for Enter's native carriage-return key text to execute form/button actions.
No protocol shape, unsafe Chromium flag, relay policy or client authority was
added for that correction.

Remove `createCliUserAppViewsComposition` wiring, its named controller/renderer,
flagged App command hook/help and detached popup adaptation to remove this tier.
The kernel App service and host seam remain independently usable. The shared
Room accessibility formatter remains a small pure module.

## Open questions

- Owner: choose additional accessibility selection/action conventions and keyboard
  modifier support; the TUI implements basic human keyboard interaction.
- Coordinator: provide a compatible approved signed App runtime for release trust
  acceptance. Live full-CLI/display checks use a private signed test runtime below.
- Reconnect grace, restart restoration and focused MCP naming remain deferred
  as documented in MULTIDOMAIN_APP_VIEWS.md; no restoration is claimed here.

## Live full CLI follow-up

`/` in the Room list focuses the existing command
input; it does not activate a session. The shortcut is listed in Room list
hotkey help. `/app view open INSTALLATION`, `/app views`, and `/app view show VIEW`
are then available without a Room. Once projected, Tab/type/Enter sends real
keyboard actions; Ctrl+W closes the view, Escape returns to the command input.
The flag-off Room list retains its existing navigation.

The Cloud `user-app-view-browser-drill.mjs` that drove this TUI beside the web
native App host is retired with that host; the old terminal component drill
remains a focused synthetic regression.

---
name: sikemux-workflows
description: Editable Sikemux workflow habits for desk browser, artifacts, and agent coordination.
---

# Sikemux Workflow Habits

Editable workflow defaults for agents in Sikemux (call `guide` for tool topics and schemas).

- **Desk browser:** Use `call` `browser` (WebKit signed in; never headless Chromium or `curl`); inspect desk tabs/profiles first, pre-fill known fields before takeover, leave tabs the person is typing or paying in alone (`newTab: true`), and check signed-in inbox or mail connectors for verification links.
- **Processes & opening items:** Use `call` `process` (`start`, workspace-only) for servers/builds/watchers and `call` `ui_open` to open files (`:line`), diffs, terminals, or mods on desk.
- **Coordination:** Handle small sequential work inline, reuse warm workers via `message`, and use `worker` (`spawn`) for independent, parallel, or long work (do not recurse). Withdraw asks answered in chat via `ask` (`edit`, `withdraw: true`). In Git repositories, message uncommitted-line owners via `message` instead of overwriting and check `call` `who_wrote` before `git log` or CI APIs.

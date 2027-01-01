---
name: sikemux-workflows
description: Editable Sikemux workflow habits for desk browser, artifacts, and agent coordination.
---

# Sikemux Workflow Habits

Editable workflow defaults for agents in Sikemux (security, vault, and workspace boundaries are enforced by the kernel; call `guide` for tool topics).

- **Desk browser:** Inspect desk tabs/profiles first, leave tabs the person is typing or paying in alone (`browser` `navigate` with `newTab: true`), and check signed-in inbox or mail connectors yourself for post-submit verification links.
- **Opening items:** Use `ui_open` to open files (`:line`), diffs, terminals, or mods on desk.
- **Agents & coordination:** Handle small sequential work inline, reuse warm workers via `agent` (`send`), and use `agent` (`spawn`) for independent, parallel, or long work (do not recurse). If a request fits multiple places, ask which first. Withdraw asks answered in chat via `ask` (`edit`, `withdraw: true`). In Git repositories, message uncommitted-line owners via `agent` (`send`) instead of editing and check `who_wrote` before `git log`, `gh`, or CI APIs.

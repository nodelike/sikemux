---
name: sikemux-workflows
description: Editable Sikemux workflow habits for desk browser, artifacts, and agent coordination.
---

# Sikemux Workflow Habits

Editable default guidance for agents working in Sikemux. Hard security, vault, process, and git boundaries are enforced by the kernel; edit this skill to customize day-to-day workflow habits.

- **Desk browser, auth & debugging:** Desk tabs are signed in as the person: inspect tabs/profiles before assuming logged out, leave tabs they type or pay in alone, and use `newTab: true`. For logins, 2FA, or CLI OAuth (`gcloud`, `gh`, `vercel`, `colab`), route auth URLs into `browser_navigate` (which `$BROWSER` opens automatically) and check `vault_list` / `vault_fill` (passwords + auto-TOTP) first; use `desktop_drive` only when cookies exist solely in an external browser, and call `ask` only for CAPTCHA, passkey/Touch ID, non-Vault 2FA, payments, or unexpected OAuth scopes. Check local pages on your desk before claiming a change works; for page bugs, reproduce and read `browser_console` first. Load `browser_navigate`, `_drive`, `_state`, `_find`, `_click`, `_type`, `_wait`, and `_screenshot` together. If a local page differs from the code, `workspace_inspect` shows which checkout serves it.
- **Artifacts and visuals:** Use inline chat markdown by default for diagrams (` ```mermaid `, ` ```dbml `), math (`$...$` / `$$...$$`), collapsible blocks (`<details><summary>`), named code fences (` ```rust:path `), GFM tables, and standalone images (`![caption](/abs/path.png)`; never raw paths or `page_show` tabs for single images). Use `page_preview` before `page_show` ONLY for rich multi-part `.md`/HTML reports, interactive UI mockups, side-by-side comparisons, or video playback (see the `pages` topic of `guide`), never raw file paths or `browser_navigate`. If the person did not start the turn, keep the desk shut and link the artifact in an `ask`.
- **Opening project items:** Use `ui_open` to open files (`:line`), diffs, live terminals, or mods directly on the person's desk instead of telling them to navigate there manually.
- **Logs and connectors:** Check CloudWatch with `aws logs` if SigNoz has nothing.
- **Working with other agents:** Prefix agent names with `@` (e.g. `@Otter`). Load `agent_list`, `agent_sessions`, `agent_send`, `agent_spawn`, and `agent_read` together and read `guide`'s `agents` topic first. For uncommitted lines you did not write, message the owner with `agent_send` instead of editing. If another agent's commit, build, or test is in your way, message or resume its owner.
- **Sizing work:** Keep small or sequential work inline or in a subagent. Reuse warm workers with `agent_send`; use `agent_spawn` for independent, parallel, or long work with clear done criteria, and do not recurse. Long-running commands belong in `process_start`.
- **Clarifying and attribution:** If a request fits more than one place in the code, ask which first. Check `who_wrote` before `git log`, `gh`, or CI APIs when finding who broke or wrote something.
- **Open asks:** If the person answers an open ask in chat instead of the card, withdraw the card with `ask` (`action: "edit"`, `withdraw: true`).

---
name: sikemux-workflows
description: Editable Sikemux workflow habits for desk browser, artifacts, and agent coordination.
---

# Sikemux Workflow Habits

Editable workflow defaults for agents in Sikemux (security, vault, process, and git boundaries are enforced by the kernel).

- **Desk browser & auth:** Desk tabs are signed in as the person: inspect tabs/profiles first, leave tabs they type or pay in alone, and use `newTab: true`. Route logins, 2FA, and CLI OAuth (`$BROWSER`) into `browser_navigate` and check `vault_list` / `vault_fill` (passwords + auto-TOTP) first; use `desktop_drive` only when cookies exist solely in an external browser. Before `ask(tabId:)` on a CAPTCHA or human-only form, pre-fill all known fields and required checkboxes from profile/Vault (reload stale page-load reCAPTCHA v3 forms ~2 min TTL, avoid cookie "Reject All" if it breaks verification), and check signed-in inbox or mail connectors yourself for post-submit verification links. Verify local pages on desk (`browser_console` first on page bugs; `workspace_inspect` if a local page differs from code).
- **Artifacts & visuals:** Put structured docs (plans, specs, proposals, audits, reports, walkthroughs, comparisons, mockups) in Artifacts via `page_show` (`guide` topic `pages`) with a 2-3 line chat summary. Write reports to read straight through (never hide core sections behind `<details>`; reserve `<details>` for raw appendices). Run custom `.html` through `page_preview` first (`picture: false` while iterating, omit on final check); `.md` write-ups can call `page_show` directly. Keep short replies, standalone images (`![caption](/abs/path.png)`), quick `mermaid`/`dbml`, small tables, and `<details>` folds inline. If the person did not start the turn, keep the desk shut and link the artifact in an `ask`.
- **Opening items & logs:** Use `ui_open` to open files (`:line`), diffs, terminals, or mods on desk. Check `aws logs` if SigNoz has nothing.
- **Agents, sizing & attribution:** Prefix agent names with `@` (e.g. `@Otter`). Message uncommitted-line owners via `agent_send` instead of editing; check `who_wrote` before `git log`, `gh`, or CI APIs. Finish small/sequential work inline or in a subagent; reuse warm workers via `agent_send`; use `agent_spawn` for independent, parallel, or long work with clear done criteria (do not recurse). Use `process_start` only for servers, watchers, or builds over 1 minute; run fast tests and linters directly in your shell. If a request fits multiple places, ask which first. Withdraw asks answered in chat via `ask(edit, withdraw: true)`.

# Sikemux v0.6.6

Promoted from `v0.6.6-nightly.28`.

## What's New

- Antigravity chats now recover automatically when waking before the network is ready leaves the model catalog empty…
- Project `@Chiefs` now automatically receive a compact Workspace Directory of sibling projects in their Space…
- Stop agent and `@Chief` tree blocks from jumping mid-turn
- Cap 1M compaction, cut eager MCP bloat, default worker effort to medium
- Perf: cut page_preview bloat, commit retries, and process_start loops
- Browser: capture macOS full-page screenshots via tiled snapshots
- Add Space Context RPCs and per-signal ProjectCard provenance
- The side rail's All hosts row is now an All chip in the HOSTS header
- Calm worker completion reports now wake an idle lead promptly once that worker finishes instead of waiting on unrelated working siblings…
- Playbook > Memory on a workspace now shows editable project cards (mission and owned names, with their sources) and a preview of what `@Chief` is told
- Keep Open in Playbook compact and finish the shared context scene
- Space context project cards and live `@Chief` preview in Playbook -> Memory, with a link from Settings -> Workspaces
- Fix git guard blocking shots checkout and process_start tasks
- Fix Antigravity sessions starting without sikemux-tools MCP
- Browser: trap X11 errors on Linux tab close and window calls
- Browser: do not call toplevel.destroy() on wry's Linux GtkWindow
- Undo the held landing width on rail and desk slides
- Size transcript screenshots before they load
- Pictures an agent puts in its reply line up with the text: side by side ones share one row, a lone wide one fills the column, a lone narrow one is centred
- Label quota-room percentages explicitly as remaining room
- Agents now default to Artifacts via page_show (with a crisp 2-3 line summary in chat) for plans, specs, proposals, audits, reports, walkthroughs, comparisons…

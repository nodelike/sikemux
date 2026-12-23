# sikemux design

Premium and dense, in the spirit of shadcn. Every value lives in the app's
`app/src/theme.rs`, most of them in its `Tokens`; the share page carries the same values as the
CSS variables named below. This covers Sikemux's own UI, not pages or mockups
made for other apps.

## Settled

- Rails and centre panes share `--surface` (`#0b0b0d` in Aura Noir), separated by
  `--border` hairlines (`#1e1e21`) over the window's `--surface-sunken` ground
  (`#060607`). The composer and lifted controls step up to `--surface-composer`
  (`#131316`) and `--surface-raised` (`#171719`); code and diff wells sink to
  `--surface-sunken` framed by `--border`.
- A chosen row, tab or menu item gets `--surface-chosen` across the whole item;
  hover is `--surface-hover`. Never a coloured stripe down the left edge.
- Agent and provider marks keep their brand colour everywhere, whatever the
  agent's state.
- Group labels are spaced capitals with a hairline after them (PROJECTS, LIMITS).
- The project tree stays a tree: spine, tick, bare icons, and the current page
  in the accent, not filled pills.
- Picker rows stay one line.
- A selection on any artifact floats a small "Add to chat" pill above it (below near the top,
  never under the composer) that quotes the words inline at the caret of the artifact's own
  composer, as the same reply chip a chat reply writes. The pill wears the window's popover
  theme (fill, hairline, ink, accent, font), never the page's, so it reads as app chrome over
  any page. On Markdown the selection hugs the picked glyphs (an accent tint, never the
  full-width block fill); an agent's HTML keeps its own selection.
- The Library's search is a bare line: a hairline under it at rest, the accent
  when focused, no box or fill.
- A Library card's picture shows the artifact's whole width from its top, in the
  theme worn, and follows the card's rounded corners inside its border.
- A starred artifact has a filled amber star everywhere; one that isn't has the outline.
- Freeze all, the one control that stops everyone's work, is pressed and held; it
  fills while it is held.
- Settings pages are one sheet, not stacked cards: each section is a spaced-capital
  label over a hairline, then hairline rows.
- Work's list is one unbroken feed: what needs the person first, then the rest newest first.
  No headers, dividers or Show more: the filter chips and each row's state say the rest.
  Snoozed calls show only under the Needs you chip.
- Work's STATE column is one plain label. Standing work that is watching or paused stays
  quiet (secondary and tertiary ink, no accent); its Triggers, Playbook and Runs show only
  when they hold something, so finite work wears none of that chrome.
- Chat transcript text is reading text at full ink; don't mute it.
- Chat detail (`Quiet` default, `Compact`, `Full`) controls how much intermediate agent work stays visible in the transcript: `Quiet` tucks thinking and routine tool runs behind a single `Worked for Ns` fold while keeping replies, artifacts, failures, account/compaction dividers, and answered asks always visible; `Compact` folds each thinking block, tool run, and system message to one line; `Full` opens them inline. While an agent is live, the activity bar renders a bare 3x3 living matrix (no border, fill or halo behind it) beside a shimmering active-phase label and fading one-line thought peek, honoring reduced motion and sleeping at 0 Hz when settled. In `Quiet`, pressing that bar opens the turn's work beneath it: the bar becomes the head of the work, and thoughts and tool runs run on under it with the newest kept in view, thoughts as plain quiet prose with no label and no rule beside them. The work folds again by itself once a reply, a steer, or a message arriving mid-turn takes over, and work cut off that way keeps a `Worked` line of its own, so nothing is ever left open without a line to fold it behind.
- An answered ask is one quiet surface in the chat: the asker's mark and the question on one
  line, then the person's answer beside a green check, with pictures sent along at their own
  shape. It opens in place onto the whole question as plain text. Nothing hangs outside the
  surface, nothing is boxed inside it, and the answer is said once.
- The fold line (`Worked for 12s · 3 tool calls`) is the agent's mark at 17, then 12.5 words
  in quiet ink and a chevron after them, over a 1px hairline the width of the column.
- A quiet stretch is a run of background wakes (triggers, letters between agents, Sikemux's
  own notes) that the core folds as one, read from `fold.stretch`; clients never guess which
  rows fold. Its fold line counts the wakes, the tool calls and the messages among what woke
  the agent (`Worked for 2m 04s · 6 background wakes · 7 tool calls · 3 messages`), leaves
  out a count of none, and says `6 wakes` on a phone too narrow for the whole line. It opens
  in place onto a trace. The trace hangs off one neutral hairline spine under the agent's
  mark (never a colour on the row's left edge). Each wake is a 12.5 medium line: the
  trigger's timer or the sender's mark, `@Name`, what it said, then its clock time and how
  long it took in mono 10.5. What woke the agent never sits above the fold line. Under a
  wake, thought is 12 on an 18 line in muted ink beside the word `thought`, held to two lines
  with `more`, and each tool call is one flat row drawn as the chat's own tool rows are: its
  icon and its word in the colour of what it did, then what it was about in mono. The kind
  of tool (`browser`, `shell`, `memory`, `agent`) and how long it took close the row in mono
  10.5, in one column under the wakes' clocks. A tap opens the row onto what it printed or
  changed. No fold sits inside the fold. `Compact` drops the fold line and shows one line per
  wake; `Full` shows the trace open.
- A file path in a reply is one chip that wraps whole: its icon, the folder dimmed where the
  column has room (Mac), then the file name, in mono 12 on the raised surface with a strong
  border. A tap opens the file or shows the full path.
- Voice lives in the surfaces already there, never in a box of its own inside one. Dictation
  writes into the composer's text area (heard words in tertiary ink until kept) and the
  composer's one row becomes discard, the level strip, the timer, keep and send, the strip in
  `--text-secondary` and as wide as the room between; its hints sit outside the box. A live
  call is one small floating card around an orb of fine luminous grains on Chladni lines, with
  no disc or hard edge behind it; minimized, it is a one-line bar under the pane's header. The
  orb and the level bars are one shader each and stop when out of sight.
- The composer's primary control (Send, Stop, Speak) is `--text-primary` with dark ink, never
  the accent; `--live` marks only a call that is on.
- Sizes under 11px in the rails and lists are deliberate; don't round them up.
- Colours come from the tokens, so every theme looks right.
- UI icons are Lucide's, copied into `shared/ui/Icons.tsx` on its 24 grid at
  stroke 2 with round ends; a glyph Lucide lacks is drawn the same way.

## Tokens

| Group    | Tokens                                                                                                                                                               |
| -------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Surfaces | `--surface-sunken`, `--surface`, `--surface-composer`, `--surface-raised`, `--surface-overlay`                                                                       |
| States   | `--surface-hover` (6%), `--surface-chosen` (9%), `--surface-active` (10%), `--surface-selected` (accent, checked only)                                               |
| Text     | `--text-primary`, `--text-secondary` (body), `--text-tertiary` (meta), `--text-disabled`                                                                             |
| Borders  | `--border`, `--border-strong` (hover), `--border-selected` (a focused field)                                                                                         |
| Ramp     | Greys mixed in oklab from the theme's ground and ink, which the surfaces, borders and text above are taken from                                                      |
| Semantic | `--danger`, `--live`, `--warn`, `--cmd`, the `--git-*` colours and the `--brand-*` agent colours                                                                     |
| Radius   | `--radius-1` 4px chips · `--radius-2` 5px controls and rows · `--radius-3` 10px panels · `--radius-4` 14px floats, each times the theme's `corners` (0–2, default 1) |
| Shadow   | `--shadow-2` a raised tile, `--shadow-4` anything floating; `shadow_small`, `_medium` and `_large` for the rest                                                      |
| Focus    | `--focus-ring`, drawn outside the element so it never moves a layout                                                                                                 |
| Type     | `--ui` (Figtree) for what the app says, `--mono` for what the machine says; `--text-3xs` 10px … `--text-xl` 20px, 13px by default; three weights                     |
| Space    | `--space-0` 2 · `-1` 4 · `-1h` 6 · `-2` 8 · `-2h` 10 · `-3` 12 · `-3h` 14 · `-4` 16 · `-5` 20 · `-6` 24                                                              |
| Motion   | `--dur-1` 90ms · `--dur-2` 140ms · `--dur-3` 220ms, `--ease-out` in, `--ease-in-out` between; zero under reduced motion unless marked `moves_when_reduced`           |

A theme is one entry in `crates/sikemux-corekit/src/themes/curated.json` or
`crates/sikemux-corekit/src/themes/ghostty.json`, or one the person made; the app wears
the palette the core resolves from it (`theme::apply`), and every token above derives from it.

## Things that are easy to break

- **Window transparency & pane backdrops.** Below full opacity (`window_opacity < 1.0`)
  every surface follows the shared four-tier opacity ladder in `app/src/see_through.rs` (applied to
  `Tokens` by `app/src/theme.rs`): window ground at `t`, every primary pane (`ui::panel`,
  `ui::pane_frame` / `app/assets/shaders/pane_fill.wgsl`, `desk::frame`, Settings, Playbook) and inactive tab
  at one unified step deeper (`t^3`) with zero double-stacking (`rows::card_fill` clears),
  lifted/inset in-pane surfaces (composer, bubbles, active tab, cards, inputs, wells) one
  step denser (`t^1.5`), and floating overlays (`--surface-overlay`, tooltips, toasts,
  sticky headers) kept dense (`0.90 + 0.10 * t`, with backdrop blur on small floating
  popovers) for legibility. All tiers converge to
  `1.0` at solid opacity. Panes always paint `--surface` on the window's ground layer
  *under* grain and picture shaders so backdrops never vanish behind an opaque scene layer.
- **Blur on large surfaces.** Blur on the rails or the stage costs frame time
  next to busy terminals. Keep it to small floating surfaces.

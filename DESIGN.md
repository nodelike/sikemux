# sikemux design

Premium and dense, in the spirit of shadcn. Every value lives in the app's
`app/src/theme.rs`, most of them in its `Tokens`; the share page carries the same values as the
CSS variables named below, and the web console its own ramp of them. This covers Sikemux's own UI, not pages or mockups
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
  agent's state. A white one (Grok) turns to the text ink in a light theme.
- Group labels are spaced capitals with a hairline after them (PROJECTS).
- The project tree stays a tree: spine, tick, bare icons, and the current page
  in the accent, not filled pills.
- Picker rows stay one line.
- A tag is one shape, `ui::Tag`: 20 tall, `radius_1`, its state's ink over a wash of the same
  ink, neutral when it names a kind and mono when it names a branch or scope. Nothing clickable
  wears it; those are chips.
- A page or list with nothing in it shows `ui::EmptyState`: a small framed icon, what is so, one
  line on why, and the one thing to do. A search with no match and a loading line stay one line.
- An ask reads top to bottom: who, the question, what is attached, the context, then
  the choices. Its options are bordered boxes that show their whole reason under the label. Only
  the filled radio marks the chosen one; the asker's own says `pick` beside its label in quiet
  text, never a filled tag. The button that settles it shows `⌘↩`, and no other key is drawn.
- An ask is one card over a chat and under the bell: the choices, `Or answer in your own words…`
  and `Go with this`. It sits on the card surface (`surface_card`: white in a light theme, the
  raised step in a dark one) with one hairline, never a tint of warn or accent. The card is the
  only place an ask has a field of its own: where a composer stands under it, that takes the words.
- On its own page an ask has no card around it. Its words stand on the page's surface, and only
  what is attached and the choices are on `surface_card`, so no card ever holds another.
  It lines up with the composer under it at every width. With more than one open, `‹ 1 / 2 ›`
  stands beside `Snooze` in its bar; at either end the arrow that leads nowhere dims and stays put.
- Inside its Work an ask has no card. It is the top of the page's one column, its words before
  what is attached: who, the question, the context, the evidence, what would be sent, the rows,
  what would run, then the choices, each in its own hairline. An artifact, link or live tab is a
  row that opens on the desk in the Work's place, never a preview in it; a picture opens there too,
  in our own viewer, without choosing it. Other asks on that Work are rows under it, `Also on this
  work`.
- `Files & links` on a Work draws an artifact as the ask does: picture, title, whose it is and
  `Open`. It leaves out what the ask above already shows, its count too, and with nothing left
  the whole block goes.
- Evidence is a plain line behind a quiet tick, up to three of them. A longer list shows its first
  two and `Show 5 more`, so the choices stay in sight.
- A settled ask leaves its Work at once. The Work goes back to `Running`, and a toast says what was
  chosen, or `Answer sent` for the person's own words. When the Work was that one ask alone, the
  toast also says it is off the list.
- `Return unfinished` and `Done` show once: on the bar over the lent tab while that is in sight,
  on the ask when it is not.
- What a Work opens takes its place on the desk, as it does from a chat or Files. Nothing else
  moves: the chat stays on the left.
- Back goes where the person came from. What a Work opened leads its bar with `Back to Work`, and an
  ask opened from a Work says `← Work`; only an ask opened from the list says `← Asks`. `⌘[`, the
  window's arrow, `Esc` on an ask and closing the last tab all go the same way.
- An ask's own page and its Work share one box, on purpose. `Return` writes to the chat and leaves the ask open; `⌘↩` or
  the filled button settles it, with what is typed going along as a note, or as the answer when
  nothing is chosen. What is chosen stands in the box as a chip that lets go of it. `1` to `9`
  choose only while no box has the focus.
- An ask's `Against it:` sits inside the option that is the pick, under its reason, at the
  reason's size and ink with the label a step stronger. It stays there when another option is
  chosen. With no pick on screen it stands on its own outside the options. Clicking a link in it
  or selecting its words never chooses the option.
- While an ask's agent works a new version in, its foot says so in one line, dots then the
  agent's and the artifact's own pills, over `Snooze` and `Answer anyway`. Until that is
  pressed only the person's own words can settle it: no other button shows, the old preview dims
  and the option titles and `pick` go quiet, while `Open` and the reasons stay readable. The
  artifact's name shortens, then its pill gives way to "is updating…", before the line wraps, and
  no banner goes on top. No count, dot or bell counts the ask.
- An ask's row over the composer, in Asks and under the bell never changes shape while it is being
  updated: same height, bell, asker and words. The dots take the time's place at the far right, and
  `updating` goes before them, with the agent's pill after it when that agent is not the asker. In
  a tight row the words shorten, then the pill leaves, then `updating`; the dots always stay, and
  the row never takes a second line.
- One dimmer, `theme::scrim()`, lies over the window. A dialog opened over another takes its
  place, and closing it brings the first one back; the window never darkens twice.
- The top bar is 36 tall: the window buttons, back and forward, open space that drags the window,
  and the status chips. The rail says what is open, so there are no tabs over the workbench until
  the person turns on Tabs in the top bar in Settings.
- Turned on, the open space holds the project's open chats, terminals and files in one line. Tabs
  narrow to 140 before the line scrolls, then fade at the edge. `×` ends an agent as End does, and
  `@Chief`'s tab has none. A chat's tab drags as its rail row does, and along the line to reorder.
  Settings and Devices show no tabs.
- A tab is live in one window at a time. The others show a quiet card in its place: a window icon,
  "Open in another window", the tab's name, then Bring here and Focus window. A chat or project
  live in another window wears a small grey window icon on its rail row.
- A window opened on one project or workspace names it in a small chip after back and forward,
  whose ✕ shows everything again. With one plain window none of this is drawn.
- A chat's header is 44 tall: its title and `@handle`, then `⋯`, Terminal and Desk, the
  same in a split and in Focus mode. The title opens the recent chats; it gives way first, then
  the handle, never the buttons. Everything about the chat that is not Terminal or Desk
  sits in `⋯`, Switch to TUI first.
- Terminal in a chat's header opens one on that chat's Desk, as ⌘T does for the chat in front,
  the only one whose tooltip names the key. While the Desk is shown alone the header is out of
  sight, so the button stands on the Desk's strip, left of Show desk alone. It is left out
  wherever the project runs no terminal of its own on this host.
- `@Chief`'s header reads its S, "Chief of staff", `@Chief`, then the mark and name of what it is
  the chief of, marked as the rail marks it: the org's logo or letter, the green folder, or the
  workspace's icon. Short of room the role goes first and whole.
- An agent's row on the phones and an open ask everywhere name the project the same way, its mark
  first. The phones' `@Chief` row is that header on one line: the project gives way, the role never.
- A near-white logo with no ground of its own stands on a dark tile on Light, wherever it shows.
- Leaving and ending are two words. `⌘W` closes an idle chat straight away, and leaves a
  working, split, or `@Chief` chat so it keeps running, never asking. End stops an agent, and
  asks only mid-turn. Both say so in a toast with Undo.
- `⌃Tab` lists the recent tabs while Ctrl is held, and ``⌃` `` the projects, in one panel: mark,
  name, where it lives right after it, and how it stands at the right edge. A long name gives way
  before where it lives does. A chat with no title goes by its project. Ten rows show, and the
  list follows the one stepped to.
- Held for 180 ms, `⌘` swaps the handles of the rail's first nine chats for `⌘1` to `⌘9` at the
  row's right edge; at rest no row shows a number.
- A chat dragged from the rail over the stage shows one accent-tinted zone that says what letting
  go does: open on the left or right, open here, or swap in here. Over the composer it goes in
  the draft instead. Two chats is the most a split takes, so Desk in a split takes the place of the
  other chat, with Undo. A terminal opened there brings the Desk the same way, holding the
  terminal alone.
- A project's row shows three agents' faces at most, then `+N`. An agent's row says one thing about
  how it stands: on a live call, making sound, its turn's mark, asleep until a time, or what it
  runs in the background, the first that holds. Its hover card says the rest, such as how long it
  has waited.
- The left rail is PROJECTS. An open project's rows are Work, Files, Agents, Changes, Library and
  Playbook: Work wears the count of what needs the person in warn ink and nothing at zero, Files
  shows only with a folder and Changes only with a repository. Files and Agents turn the right rail
  to that page; the others open on the desk, and a row's shortcut does what a click on it does.
  Hosts live only in the top bar's Devices gauge: a dot
  under strain, no count, faded with one healthy device. Its popover is a glance card,
  one-line device rows and Open Devices, never load tables.
- A phone's drawer lists every project once, in the Mac rail's own order and never grouped by
  org: an org's project wears the org's logo or letter where a personal one has its folder. Rows
  are 38 points and tree rows 34, touching, so the whole width takes a tap. When a project's
  server can't be reached the row stays with a hollow ring and a dimmed name, and one line under
  the list says what brings it back, never an alarm colour. A project the org has put away or
  stopped sharing keeps its place and its org, with its mark faded, and the row says "View
  only", "Archived" or "Not shared any more" once in tertiary ink.
- The terminal app's rail follows a project's name with its org's first letter on a chip, faint
  once access is over, then how many repositories it has when there are several and there is
  room. The name comes first, and a project no org holds has no chip.
- The right rail's chats come in three folding sections, PINNED, OPEN and RECENT, each a group
  label with its hairline and chevron (and its count when folded), shown only when it has rows.
  PINNED and OPEN start open, RECENT folded. Open sections list from the top in that order;
  folded ones dock at the foot, just over the page icons, in the same order, and the rows above
  scroll under them, never past them. Folding glides a heading down to the foot as its rows
  close; opening lifts it back up as its rows come in. A filter opens every section that matches.
- Plan limits sit at the foot of the right rail's chats, over the page icons, as a folding LIMITS
  section for the agents the rail lists. Every account is one line of the same shape: the agent's
  icon and the masked email, then its session's tick meter with the week's thinner one under it and
  both percents, or, with no limits to draw, the reason at the end: Past due, Sign in, No plan
  limits. The meters share one start, set by the longest email, and a long email is cut once, in
  its middle. Under 270px the week's percent goes and its thin meter stays. Names,
  models' limits and resets are in the popover, never the row, and no dot stands in for them; rows
  have no tooltip. Only a row a press acts on lights on hover.
  Past two fifths of the rail its rows scroll.
- The bar-graph icon at the right end of the rail's footer opens every account's limits, on every
  rail page; pressing a row in the section opens the same popover on that account. The icon wears
  the page icons' ink and never shows a level or a colour of its own.
  Its popover lists one row per account: the agent's icon, the account with a quiet chevron, its
  plan, then a line for every limit it has: its name, a tick meter, the percent used and the time
  left to its refill, with the hour it refills in the line's tooltip. The lines start under the
  icon, never indented to the name. Meters are quiet ink, amber from 70% and red from 90%, and are
  all one length on one pair of edges: names, percents and times take only the room they need, a
  model's name too long is cut in its middle, alike on each of its lines, and the meters have all
  the rest. An account that holds resets says how many
  are left under its meters, with their kinds and the first one's last day. Header, rows and footer
  share one margin on both sides. Accounts with limits come first, then those without, which say why
  at the row's end; the rail keeps the same order.
- The person picks which accounts Plan limits shows, each computer for itself. The plan, or why
  there are no limits, stands flush right over the times; pointing at the row, or the keyboard
  reaching it, swaps it in place for a crossed eye that hides the account, ringed while the
  keyboard is on it, its tooltip above it and clear of the numbers. Hidden accounts leave
  the rail and wait behind "N hidden" at the popover's foot, their rows whole but for a quieter
  name, with an open eye that brings them back. With none hidden the foot says "Add an account";
  with all hidden they are simply listed under a line that says so. Hiding changes only what is
  shown: a hidden account is still read and still takes new chats. The rail has no eyes.
- An account goes by the name its agent gives for it and a masked email, "Sam · sam…e@acme.com",
  beside the agent's own icon and never a face. With no such name the masked email stands alone;
  the agent's name shows only when neither is known. A signed-out account keeps the name and email
  it last had, so it says which one to sign in to. The plan limits and the composer's account
  picker use a person's first name alone, so the email has room; a team's name stays whole.
  Percents beside an account are of the limit the chat's own model spends, and say "used" or "left".
- Pressing a row turns the popover to that account, with "All accounts" as the way back: its
  plan and whether new chats start there, every limit on the same one line, a little taller, then
  on a sunken ground at the foot the resets it holds, one line each. Timed windows refill; a reset
  refills one now. A used reset holds for five seconds beside its Undo before it is sent, even with
  the popover closed.
- Terminals live on the right rail's Terminals page, its icon dotted red when something
  failed: New terminal, Connect…, then PROCESSES (failed first), SHELLS and IN CHATS as one-line
  rows. IN CHATS is there only while a chat's Desk holds a terminal: the command it runs (else its
  shell), its port, its host when that is another one, and the chat's `@Name`. A running row offers
  Stop and an idle one ×, never both. The Desk tab reads the same command and port.
  A machine reached over SSH is a terminal with its address, never a host. Connect… lists the
  SSH config's hosts, then "On your tailnet" while Tailscale runs: a dot, Online or Offline, and
  Install Sikemux here behind the row's ⋯.
- A shared process keeps its one line. The Tailscale mark and port stand in for its port when
  only the tailnet can open it; an amber `Public` pill does when the internet can. Its links live
  in a card beside the rail: private first with a QR code, then the public one, which asks in
  amber before it opens. What stops a link is said in that card with the one thing that fixes it.
- Amber on a link means the internet can open it, and nothing else. While any is open the top bar
  wears an amber `Public` chip, whose popover ends it in one click.
- ⌘T opens a terminal on the Desk of the chat in front, else in the project; New terminal always
  means the project, so it drops its ⌘T hint while a chat is in front. Terminal in a Desk's + and
  in an empty Desk's list names ⌘T.
- A terminal pane is the terminal alone. Two quiet things may float on it: Ask on a failed
  line, and `reading ×` while an agent may read it.
- A command an agent suggests for a terminal is a card with one button: Run here, Paste over
  SSH, where only the person presses Return.
- A permission is a part of the sheet on the message box, as questions and queued messages are:
  the sheet's own fill, a hairline between parts, and amber only on the shield at the right. It
  says who asks, then what: a command wraps in a sunken mono well with no joined characters, a
  path in medium ink. Past 162 tall it scrolls, or sooner (down to 54) in a short pane or beside
  other requests, cut mid-line and fading so a cut never reads as its end. Tab reaches a text
  that scrolls, with the focus ring, for the arrows, Page Up, Page Down, Home and End.
- A permission's answers run in from the right, the main one last at the edge: `No`, `Yes, and
  don't ask again`, then `Yes`. The main one is the agent's first answer, passing over one that
  lasts for good, and is ink-filled as Send is, on the top request only. The other ways to say
  yes are quietly filled and no is bare. When they don't fit on one row they are full-width lines,
  names at the left, the main one on top.
- On phones a permission is always the same three lines: the shield and title with `‹ 1 of 2 ›` at
  the right, the command on one line that scrolls sideways and fades at the edge with more, then
  `No` and `Yes` at the right. The agent's other answers sit behind `…`, in its own words, in a menu
  above the card.
- When the requests are too tall for the pane they alone scroll, down to one line, and the bar
  shows while part of one is out of sight; questions, queued messages and the message box stay
  put. Only a pane too short for that line cuts the message box. A sheet under 160 wide halves
  its side space so short words stay whole.
- A filed report is one line over the composer. Under 500 wide it is two: the issue as only its
  number, then the title, with × over a Copy link icon at the right. Under 220 the title goes.
- A selection on any artifact floats a small "Add to chat" pill above it (below near the top,
  never under the composer) that quotes the words inline at the caret of the artifact's own
  composer, as the same reply chip a chat reply writes. The pill wears the window's popover
  theme (fill, hairline, ink, accent, font), never the page's, so it reads as app chrome over
  any page. On Markdown the selection hugs the picked glyphs (an accent tint, never the
  full-width block fill); an agent's HTML keeps its own selection.
- The Library's search is a bare line: a hairline under it at rest, the accent
  when focused, no box or fill.
- A button over the Playbook's art fills with the card surface and wears the strong border, so its
  edge holds over the picture.
- A Library card's picture shows the artifact's whole width from its top, in the
  theme worn, and follows the card's rounded corners inside its border.
- An artifact's bar is its title and version, then Send pins, Share, Snip and `⋯`, led by Back to
  Ask when a call brought it up. Star, Export, width, the default browser and clearing the pins
  sit in `⋯`.
- A Desk page shows one notice under its bar: the page's own dialog or sign-in, then a handover,
  then an older version, then who sent it. The rest wait behind a dim "1 more notice".
- A key at the end of a Desk page's address offers to save the login just used there: lit while
  it waits, quiet once Vault holds one for the site. Its card hangs from the page's top right.
- A starred artifact has a filled amber star everywhere; one that isn't has the outline.
- Freezing stops every agent on every host, and ⌘⇧. does it. Only then does the top bar wear a chip,
  a snowflake and `Frozen · Resume` in the accent: one click resumes. Stopped at the spending limit,
  the chip and ⌘⇧. open a card that raises the limit and resumes in one step; nothing resumes past
  it. Unfrozen, nothing shows.
- Settings pages are one sheet, not stacked cards: each section is a spaced-capital
  label over a hairline, then hairline rows.
- Each kind of setting has one home. Settings is you and this host, including
  Notifications & limits (quiet hours, question batches, what agents may use).
  A project's Playbook is one project: Rules & Memory, Decisions, Team & Safety, Schedules and
  Settings, all in one column width. A narrow pane gives the tabs a line of their own and shorter
  names (`Rules`, `Team`). Trust sits in Team & Safety alone. A host-wide setting shows in the
  Playbook only as one row with Open in Settings. Devices is the only
  list of hosts and phones; Account says how many and offers Manage in Devices.
- Several Sikemux servers draw as one. The rail and pickers never name a server; an org whose
  server can't be reached wears the muted ring and says why on hover, and what is already
  on this host stays usable.
- Adding a server is one centred card that asks one thing at a time, starting with the work
  email. A Microsoft sign-in wears its own mark: a white button on dark, an outlined one on light.
- Work's list is one unbroken feed: it runs by state, what needs the person first and Done last,
  then newest first. No headers, dividers or Show more: the filter chips and each row's state
  say the rest. The Needs you chip always shows, even at 0; snoozed calls show only under it.
- Work that is done is one quiet, muted line that names no holder. Red is for Blocked alone;
  a wait on CI, a check or other Work is Waiting, in secondary ink.
- Work's search sits at the right of the header row, above its hairline, opposite the page's
  name. It gives way before the name does, and in the tightest pane rests as its glyph. The
  filter strip under it holds chips alone, which wrap in a split pane so none is ever cut off.
  A search works inside the picked chip and starts the list from its top, every chip stays put
  and counts matches, and snoozed or dropped Work that matches shows as a row, so a search
  never denies Work that is there.
- A Work's page keeps the chat's own composer at its foot in every state, a chat open beside
  it or not. Its empty draft names who reads it: `Add a note or tell @Nami what to do next…`, or
  `Tell @Nami what to do or pass on to Ankit…` once a teammate is on it, never "everyone". With an
  ask open the same box settles it, and the hint says both. The page fades out over its last 36px
  above the composer. Dropped Work shows none.
- Work's STATE column is one plain label. Standing work that is watching or paused stays
  quiet (secondary and tertiary ink, no accent); its Triggers, Playbook and Runs show only
  when they hold something, so finite work wears none of that chrome.
- Work's Team section only reads: who shares the project, then each teammate whose agents asked,
  one line each, opening in place on what was asked and answered. Nothing there grants, pauses or
  ranks trust, because teammates in the same org already have it.
- A project is a name and a place to work; repositories are something it may have. With none,
  nothing about git shows: no Changes row in the tree, no worktree switch, and Changes itself is
  one calm line with a way to attach one, never a warning. With one, git reads as it always has.
  With several, Changes is one scroll of them: a 40px row names each repository with its branch,
  commits to move and its own Pull, Push and pull request, over its files. Those with changes come
  first, a clean one is its row alone, files start shut so a large diff never buries the next
  repository, and the names stay pinned while their files pass. Rows come from what the project
  already knows; a repository is read only once it is in view. The bar pulls, pushes and fetches them all at once; one that is
  refused says why under its own name, with **Pull and retry**, and the others still finish.
- Files shows a project's only folder as a flat tree, under one line with its branch and how
  much changed. Several repositories and folders are bold rows of one tree, the main one open,
  each with its branch and a dot when it changed; hover opens a terminal there. The rail drops
  Changes while no repository is here. Files stays while the project has files here or a
  repository elsewhere to get, which its empty page offers with **Get the code…**.
- Repositories this host has no copy of fold to one muted **Not on this host (N)** line under
  Files and Changes, each offering **Clone** and **Link folder…** on hover.
- Finder and `+` rows name the repository only when there are several to tell apart. A few
  artifacts join the files of such a project; one with no folder searches its Library alone.
- The Playbook's branch chip counts instead with several repositories: `3/13 repos · 2 changed`.
- New project asks only for a name on one small sheet. No code, a new repository or existing ones,
  and the folder, wait behind Attach a folder or code. Settings keeps a project's repositories as rows under General. Main is a star,
  as in Changes; detaching leaves the folder alone, so it asks nothing and offers Undo.
- An org's projects sit in the one PROJECTS list with the person's own; a small quiet org mark is
  the only difference. Only a project in the org's catalog wears it: any other keeps the green
  folder, even in an org's workspace or with its board shared, and its tooltip says which. Code that isn't on this host is a muted line with **Get the code…**,
  never an error, and a project with none of it here opens like any other.
- Get the code… is one small sheet: the main repository is ticked, the rest are offered, and two
  quiet rows under them link a folder already here or find code already on this host.
- The first run asks one thing: sign in to your team, or start on your own, as two equal tiles. A
  team's projects follow its sign-in, so nobody who joins one is asked for a folder.
- An agent installs and signs in inside its own tile, one at a time, and the first run goes on once
  one is ready, even while another still installs. Folders agents already worked in are offered next; with none, a project needs only a
  name, and code stays behind Attach a folder or code.
- What the org allows is one 40px line atop the project: read only, put away, no longer shared, or
  kept on the org's own host. It is said once, in secondary ink, and nothing is taken off this
  host for it. Work kept on the org's host hides what only runs here, such as New terminal.
- A project without files is not a broken one: it opens on "No chats yet" with one New chat button,
  and leaves out terminals, processes and file buttons rather than showing them empty.
- A project whose code sits under an org's repositories but isn't in its catalog says so on that
  same 40px line, `Local · not in <Org>`, neutral and never a warning, with **Publish** or
  **Ask to add** as a filled button and a quiet way to put it away for good. Nothing in it waits
  on the org.
- What a project may do with an org is one short list, the same in the rail's menu, the project's
  settings and Settings → Team; with several orgs each gets its own submenu. A way out names what
  is kept: **Keep as my own**. Once asked, every one of them says **Cancel request** instead.
- A project its org put away or stopped sharing leaves by **Close project**, the one way out any
  project has, and asks first.
- The org's other projects are never rows in the rail. They are in one sheet, **Browse <Org>
  projects**: rows at least 48px high of name and one faint line, with at most two
  buttons, and the last row in view cut in half when the list goes on.
- What people ask of an org is the second tab of that sheet, **Requests**: what waits first, then
  what was answered with its outcome as a tag. The same request in Asks is one card with
  **Reject**, **Change & Approve…** and **Approve**, in that order, and leaves for everyone once
  one person answers. Both name a request by what it is for, such as `Create Gift cards`.
- Renaming a project changes its name, for everyone when an org holds it, and sits in its menu
  and Settings. Renaming the folder is the pencil beside the path in Settings, nowhere else.
- When repositories of a project are also projects in the rail, one 35px line above them in
  Settings says how many and offers to merge them; pointing at it lights their rows, and ×
  keeps them apart for good. Merging counts what comes along first, and its toast offers Undo.
- Chat transcript text is reading text at full ink; don't mute it.
- On phones the transcript fades out over 20 under the header and above the composer, and only on
  a side with more to scroll to.
- An agent's work in a chat has three levels and never a fourth: one line, the flat trace it
  opens onto in place, and one opened output under a call. Nothing opens itself, and once a
  turn settles the reader's own press decides. Chat detail (`Quiet` default, `Compact`,
  `Full`) sets how much stays in view: `Quiet` tucks thinking and every tool call, failed ones
  too, behind the line and always shows replies, questions, artifacts, running subagents,
  changed files, account/compaction dividers and answered asks; `Compact` and `Full` drop
  the line and draw the same flat rows in place. A thought always shows all of its text.
- An answered ask is one quiet surface in the chat: the asker's mark and the question on one
  line, then the person's answer beside a green check, with pictures sent along at their own
  shape. It opens in place onto the whole question as plain text. Nothing hangs outside the
  surface, nothing is boxed inside it, and the answer is said once.
- `Open ask`, with the bell, opens an ask beside its chat from anywhere: the island, the bell,
  a chat, Work or a Mac notification. An artifact's own `Open` opens the artifact. On the Asks
  page, `Open chat` shows only when the asker's chat is not already beside it.
- The fold line is the same line live and settled, so it does not move as a turn settles: a 17
  slot (the bare 3x3 living matrix while the turn works, the agent's mark once settled),
  then 12.5 medium words in quiet ink and a chevron right after them, over a 1px hairline
  the width of the column. Live, it says `Working · 41s` from the first thought to the reply,
  whatever is being read or run; only waiting, retrying and reconnecting take its words
  (`Waiting for you · 41s of work` beside the mark). Settled, it says what the core counted in
  `fold.did`: the first two kinds as phrases, then the rest as a count (`Worked for 54s ·
  edited 2 files, ran 1 command, 3 more`), or `7 tool calls` when no kind has a name;
  `Stopped after` when the person stopped it, and no time under a second (`Worked · read 1
  file`). A turn that only thought does not fold: its thinking stays out in full under a plain
  line with nothing to press. The line
  heads the turn's work in the transcript and live work folds as settled work does: shut
  until pressed, and work that a reply, a steer or a mid-turn message cuts off keeps a line
  of its own. The matrix honors reduced motion and sleeps at 0 Hz when settled.
- Under the live line in `Quiet` stands the live window: the trace's own rows, as tall as
  they are, with no blank room under them. It grows with each new line to 116 tall and stays
  there, so from then on the chat above never moves while work streams. New lines come in
  from its foot at 96 to 260 points a second and fade out over 26 at its head. When
  more than two windows of work wait, the page fades out, the newest fades in as it rises 6,
  and each stays 0.8 s. Rows in it do not open, though a file's name is still a link. Pressing
  the line springs it open onto the whole trace. When the reply starts, the line settles and
  the reply grows into the window's room; what a short one leaves folds once as the turn
  ends. Under reduced motion the lines snap, at most once every 0.8 s, and behind another app
  they land as they come. Caught up, shut away or out of sight, it draws no frames.
- On phones the live window grows to 100 tall, about three rows. The keyboard folds it to its line.
- The trace is one flat list wherever work opens (a turn, live work, each wake of a quiet
  stretch), hung off one neutral hairline rail under the slot (never a colour on the row's
  left edge): no branches, no cards, no fold inside the fold. A 5 dot in quiet ink stands on
  the rail beside each thought, the rail left open around it, and a 9 tick reaches from the
  rail towards each call and fades to nothing, lit while its row is pointed at. The rail
  runs from the fold's line, or from the first dot or tick where there is none, and fades
  out over its last 44 where the work ends. While the turn runs, the newest row's dot or
  tick is the accent. A call is one row: its icon at 13 and its word in mono, both in the
  colour of what it did, what it was about, then `×N` and how long it took in mono 10.5 in
  one right-hand column (nothing under a second, a clock while it runs). No word names the
  kind of tool; the icon carries it, with a tooltip on Mac and the spoken label on phones. A
  thought is plain prose in muted ink, 12 on an 18 line from the icons' column to the right
  edge, 10 clear of what came before it, with no label, rule or button, and never cut. Only
  an opened output has a fill.
- A subagent is one row (its mark, its name, its task, how it stands) that opens the
  subagent's own chat over the pane, with a way back. It never unfolds in place.
- A quiet stretch is a run of background wakes (triggers, letters between agents, Sikemux's
  own notes) that the core folds as one, read from `fold.stretch`; clients never guess which
  rows fold. Its fold line also counts the wakes, and the messages among what woke the
  agent (`Worked for 2m 04s · 6 background wakes · 3 browser steps, 4 more · 3 messages`),
  leaves out a count of none, and says less on a phone too narrow for the whole line, down
  to `6 wakes`. Each wake heads its rows in the trace with a 12.5 medium line at full ink:
  the trigger's timer or the sender's mark in quiet ink, `@Name`, what it said, `replied`
  when it did, then its clock time in the time column. What woke the agent never sits above
  the fold line. `Compact` drops the fold line and shows one line per wake until pressed;
  `Full` shows the trace open.
- A file path in a reply is one chip that wraps whole: its icon, the folder dimmed where the
  column has room (Mac), then the file name, in mono 12 on the raised surface with a strong
  border. A tap opens the file or shows the full path.
- Voice lives in the surfaces already there, never in a box of its own inside one. Every
  composer has the mic; none changes size as it starts to
  listen. Dictation writes into the composer's text area (heard words in tertiary ink until
  kept) and the composer's one row becomes discard, the level strip, the timer, keep and send,
  the strip in `--text-secondary` and as wide as the room between; its hints sit outside the
  box, and only around a composer that has its context line under it. A live call is one small
  floating card around an orb of fine luminous grains on Chladni lines, with no disc or hard
  edge behind it; minimized, it is a one-line bar under the pane's header. The orb and the
  level bars are one shader each on Mac and one canvas each on phones, and stop when out of
  sight.
- Quick dictation on iPhone is one short sheet over whatever is open, in the colours of the
  host it speaks to: `Dictate to` and a project pill, the heard words at 17, the level strip,
  one quiet line saying where the audio stands, then Discard beside a filled Stop & Review.
  The pill opens its projects in place of the words and listening goes on. While the sheet
  holds speech only its own buttons close it, and its words land in the composer unsent.
  It closes any sheet already open, and the app lock covers it. Opening the chat can be
  cancelled; the words stay in the sheet.
- Outside the app, dictation is one filled microphone: a widget, a control, and a 28 circle at
  the end of the Live Activity's header, never a row of its own.
- Quick dictation on Android is one sheet over whatever is on screen: what it is doing and the
  timer, the level strip, the heard words in tertiary ink, the project it goes to as one pill,
  then Discard and `Stop & review`. While the phone or the app is locked it shows only the
  state, timer and strip, never a project, host or word. It never sends: the words land in the
  chat's composer. A host that says no never costs the recording: the sheet keeps it and offers
  another try or another project. When HyperOS blocks the lock screen tile, one dismissible
  banner above home says so and leads to Voice settings.
- The composer's box has a neutral edge: `--border` at rest, `--border-strong` while it is
  written or spoken in, never the accent, YOLO included. Its one `+` adds
  files or a folder. The sheets `/` and `@` open
  are as wide as the box and run behind its top corners, so the chat never shows between them.
- Everything that sits on the composer shares its one sheet, the dock, a hairline between parts:
  asks, queued messages, the agent's plan, its teammates, then what is running. Each part has the
  same 30 tall header with its chevron at the right edge. The plan starts folded to
  `Plan 3 of 6`. A long list scrolls past 264, fading at whichever edge has more beyond it.
- Tall parts of the dock take turns so the chat stays in view: an open question folds the plan
  and the lists, an open plan folds the teammates and the running work, and a press on a folded
  header opens it in place of the other. All folded, the dock is one line, teammates first; in
  a composer under 420 wide it keeps only icons and counts.
- Teammates in the dock are the agents this chat started: those that need you, then at work,
  waiting, and failed or finished unseen, four before `{count} more`. Each is a 30 tall row: face,
  `@Name`, what it does or asks, time, state mark, chevron. A press opens its chat. With none
  left the part is gone.
- On phones the dock has 36 tall rows and shows a permission, else the asks, then one open list
  over one line of counts, 48 tall. A press on a count opens its list in place of the other. The
  keyboard folds the lists, and beside a permission it hides them and the counts.
- What a project can run is a Command, never a task or process: the desk's `+` lists them by name
  under Commands, one that runs with the live dot, whose click shows its terminal. The Playbook's
  Settings adds, changes and stops them.
- The line under the composer is words, not chips: one size, one grey, set apart by space, with
  no pill, fill or hairline, each brightening on hover. On the left the host, only when more than
  one is linked, then the project until the first message, then the branch; on the right who
  asked, what is scheduled and the account. A new chat's host, project and account are one step
  brighter. The line is always one row: when both sides don't fit, names shorten with an
  ellipsis, the branch first, while icons, counts and the account's chevron stay whole. A narrow
  composer names this host by its icon alone; a narrow new chat also leaves out the project's
  scheduled count, `Smart pick`, and the branch beside its worktree switch.
- A chat's triggers are one count on that line. Only watchers: the live dot and `2 watching`.
  Only scheduled runs: a clock and `4 scheduled`. Both: the live dot and `5 triggers`, with the
  split (`1 watching · 4 scheduled`) in its tooltip and in the popover it opens.
- The composer's primary control (Send, Stop, Speak) is `--text-primary` with dark ink, never
  the accent; `--live` marks only a call that is on. With nothing to send it rests on
  `--surface-active` with a tertiary arrow, so it still reads as Send in a light theme.
- On a phone's sign-in screens, Continue on an address the person types is filled with the
  accent; a provider's own button (Microsoft, Okta) is `--text-primary` with dark ink.
- Sizes under 11px in the rails and lists are deliberate; don't round them up.
- Colours come from the tokens, so every theme looks right.
- UI icons are Lucide's, copied into `shared/ui/Icons.tsx` on its 24 grid at
  stroke 2 with round ends; a glyph Lucide lacks is drawn the same way.

## Web console

app.sikemux.com's account and org pages are the same design in a browser: `server/app/src/kit`
holds the tokens (`theme.css`) and every shared part (`kit.css`, `index.ts`). A page is made of
those parts and has no colours or sizes of its own.

- **Frame.** A 56px strip of workspaces on `--surface-strip` (the mark, you, a hairline, your orgs,
  add), a 232px sidebar on `--surface-side`, then one 1040px column centred on `--surface`, so a
  title keeps its left edge from page to page. On account, settings, policy and billing pages
  the cards stop at 820px, from that same edge. The sidebar folds to icons, on its own from 701 to
  900px. At 700px and under the strip lies along the top with add always in view, and pages move to
  a bar along the bottom, the rest behind More. What waits for the person is counted in the accent
  beside the page's name, and is a dot where there's no room for the name.
- **Ground.** Flat surfaces and hairlines, sign-in included. No canvas, grain or picture.
- **Tables** are cards that open on their column headers. Search, filters and counts sit above the
  card, never in it. A narrow table folds columns into the line under the name rather than scroll.
- **One solid button** a page or dialog, in the text's colour. Cancel is a quiet button. A
  destructive step asks in a dialog; what can't be done yet is dimmed, with the reason beside it.
- **Loading** draws the page's own title, search and headers at once, and `--bone` shapes at the
  height of what they stand for. A circle stands only for a person.
- **Dialogs**, menus and drawers sit on `--surface-overlay`; a dialog has the 14px radius and
  opens over `--veil`. A radio is a fixed 18px circle, whatever text is beside it.
- **Light and dark** are one ramp under the same names. In light, cards are white with
  `--shadow-card`, and `--accent` deepens to `#7450c7` to stay readable. Account's Appearance picks
  Dark, Light or System for that browser, set before the first paint. Shared artifacts and
  request links follow the same choice; shared chats stay dark.
- **Request links** (`/r/`) put the artifact on the left and its thread in a 400px rail on the
  right, with no header of its own: the question comes first. Under 860px the thread is a sheet
  over the artifact, opened from a bar that holds the question. With no artifact the thread is
  the page. A decision that can't be taken back asks once more in place.
- An email address is masked wherever it isn't being typed.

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
  `ui::pane_frame` / `app/assets/shaders/pane_fill.wgsl`, `desk::frame`, Settings, Playbook) and inactive desk
  page at one unified step deeper (`t^3`) with zero double-stacking (`rows::card_fill` clears),
  lifted/inset in-pane surfaces (composer, bubbles, active page, cards, inputs, wells) one
  step denser (`t^1.5`), and floating overlays (`--surface-overlay`, tooltips, toasts,
  sticky headers) kept dense (`0.90 + 0.10 * t`, with backdrop blur on small floating
  popovers) for legibility. All tiers converge to
  `1.0` at solid opacity. Panes always paint `--surface` on the window's ground layer
  *under* grain and picture shaders so backdrops never vanish behind an opaque scene layer.
- **See-through chat boxes.** Over a backdrop the person can thin the chat's boxes
  (`chat_box_opacity`, 1.0 down to 0.5, `Tokens::chat_boxes`). Only short things you glance at
  fade: your messages and the box you edit them in, the message box, and one-line notices such
  as "Filed". Anything you read closely or fill in (cards, drafts, code, tables, pictures, the
  sheet above the message box) keeps its look. As a box thins it gains a faint ink outline and its
  grey text steps up one tier (`see_through::chat_box*`). Messages and notices never get their
  own blur. The sheet ends at the message box's top edge, so nothing shows through from behind it.
- **Blur on large surfaces.** Blur on the rails or the stage costs frame time
  next to busy terminals. Keep it to small floating surfaces.

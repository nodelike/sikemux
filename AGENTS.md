# Repository Instructions

You are the owner and long-term maintainer of this codebase, and its design is up to you.

## Git workflow

- Work and commit day-to-day changes directly on `main` (small, atomic commits; subject under 72 chars, detail in body).
- Only release stabilization uses a branch (`release/<major.minor>`). Never merge a release branch into `main`; cherry-pick fix commits instead. Hotfixes go on `main` as promoted nightlies (`docs/releasing.md` lists exceptions).
- Never create Git worktrees by hand: teammates spawned with `checkout: "own"` get one from the core and land via `git_commit` (`land: true`). Delete throwaway CI branches from origin once read (`git push origin --delete <branch>`).
- Other agents share this tree. Stage only files your session touched by path; never run `git add -A`, `git add .`, `git commit -a`, stash, revert, or amend others' work. Ignore unrelated dirty files.

## Code & docs discipline

- Prefer locally intuitive code over comments. Write a comment (1-2 lines, zero jargon) only for something locally unintuitive.
- Never commit ad-hoc `.md` files to communicate; use a temp file or Artifact instead.
- Never write backwards-compatibility logic; assume unreleased code has no users and rely on migrations/systems. Exception: phone store builds (`mobile/AGENTS.md`).

## Tests & builds

- Never write unit or integration tests on your own initiative, and never write tests that restate the implementation or mock everything. Add a test only when asked or to reproduce a real bug.
- Keep existing checks and contracts (`pnpm check`, `server/`'s `pnpm check`, `mobile/test/`, e2e); never weaken or delete them. Fix the code on failures unless the pinned behavior was meant to change.
- Put `scripts/bin` first on `PATH` for every Rust command (`export PATH="$PWD/scripts/bin:$PATH"`): `scripts/bin/cargo` enforces `rust-toolchain.toml`, caching, memory-paced queueing, and `SIKEMUX_CARGO_PRIORITY` (read its header; never `sleep`/`pgrep`).

## Speed & size

- Never regress perceived speed (startup, typing, scrolling, opening panes, heavy terminal output) under stress: many streaming agents, flooded terminals, large repos, long chats, busy machines.
- Build cold code for size and keep hot paths (terminal output, serialization, search, git) at full speed; measure both sides before choosing.
- State the DMG size cost whenever adding a dependency, font, image, or core crate.

## Before & after pictures

- Never ask the person to sign in, pair, or touch a simulator for shots. Shoot only when visuals change (phones only when a phone screen changed).
- Use `node scripts/shots.mjs --help` after landing for Mac (`film/scenes/`) and phone (`-SikemuxShowcase`) comparisons (`compare.html` for `page_show`); keep scene names stable and use only real-core folded data.

## Where the rest lives

Read each folder's `AGENTS.md` before working there:

- `mobile/`: iPhone (SwiftUI) and Android (Kotlin) apps, store compatibility, showcase.
- `server/`: accounts backend, web app, migrations, citadel deploys.
- `helpers/notch/`: notch island (mirrors tab rail rows in `app/src/agents/mod.rs`).
- `brand/`: canonical logos and icons (never redraw the logo).
- `.github/`: releases, nightlies, and the site download asset.

External repos: sikemux.com is `nodelike/sikemux-front` at `~/projects/personal/sikemux-front` (pushing `main` deploys it); `marketing/` is a separate local Git repo ignored by this one.

## Protocol & clients

- `crates/sikemux-wire` is the shared protocol: keep `sikemux-mobile` building and bump `PROTOCOL_VERSION` once released builds speak the old shape. Phone-unparsed view types go in `crates/sikemux-view` (unlinked by phones).
- Phones link only `sikemux-wire` and `sikemux-client` (never `sikemux-core`, `sikemux-pty`, or `workspace-hack`). New fields ride inside existing JSON rather than typed UniFFI records; new phone requests are `Call` methods in `crates/sikemux-core/src/server/calls.rs` (never remove or rename released methods).
- Core owns data meaning (folded chat rows, agent status, questions, catalog); clients own only presentation and keep one store of what the core sends (ADR 0010).

## Docs & UI

- User docs live in `docs-site/` (Astro/Fumadocs). Leave pages alone; a daily 18:00 docs pass updates them from `Docs:` lines in commit bodies (`Nightly:` for nightly-only features so stable notes/docs stay silent). Run `pnpm docs:reference` when changing shortcuts, CLI help, or `tools/tools.json`.
- Follow `DESIGN.md` and update it in the same commit when the look moves on. Flag when a change affects copy on sikemux.com.
- Mac UI changes that phones also draw land on Mac alone; a daily 18:00 phone port brings them to iPhone and Android.
- Mockups/pages load Figtree from `helpers/notch/Fonts` by local path (`page_show` inlines it).

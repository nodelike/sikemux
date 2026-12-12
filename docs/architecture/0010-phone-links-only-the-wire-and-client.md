# ADR 0010: The phone links only the wire format and the client, and the core owns what the data means

- Status: Accepted
- Decision date: 2026-10-10, revised 2026-10-21, 2026-11-06 (twice) and 2026-12-12

## Context

When the phone app first shipped on Expo ([ADR 0008](./superseded/0008-mobile-app-expo-and-rust-client.md)),
over-the-air updates reached only builds with the same native code fingerprint, Rust included.
`sikemux-mobile` depended on the whole of `sikemux-core`, which pulled in `sikemux-pty` and
`workspace-hack`. Every change to the core's server, every terminal change and every desktop
dependency change forced a native rebuild. In the 60 days before this decision, 112 commits
touched `sikemux-core`; about two thirds of the files they changed were server code a phone
never runs. Both phone apps are now native (SwiftUI in `mobile/ios` and Kotlin + Jetpack Compose
in `mobile/android`), with no over-the-air updates, and the same crate boundary keeps phone
builds small, fast to compile and insulated from desktop changes.

## Decision

- **Two crates hold everything the phone links from the core.** `sikemux-wire` is what the
  core and its clients send each other: frames, requests and their answers, events, and
  joining a host, with the terminal and CLI shapes those carry. Not all of it is what the
  phone's Rust acts on, since the Mac's requests and events decode typed there too. What
  moves there rarely stays; what moves often, such as the topics of `Event::Changed`, the
  workspace and the agent catalog, does not. `sikemux-client` is how a client talks to a
  core: the connection and its requests, reaching a paired core over iroh, the phone's side
  of joining a host, and what a device signs for the accounts server.
- **What the phone only passes through as JSON lives in a crate it does not link.**
  `sikemux-view` holds what clients read as JSON and draw: a chat's rows, the device view,
  goals, the inbox, preferences. A contract type goes in `sikemux-wire` if the phone's Rust
  acts on it, and in `sikemux-view` if it does not. Such a type names `sikemux-wire`, never
  the reverse, so a message that carries one holds it as JSON. A type only the code host
  plugins fill, such as `Pull` or `TrackedItem`, stays in `sikemux-plugin-api`, which the
  phone does not link either. A terminal's frames, which the phone never draws, are
  `sikemux-grid`'s, and agent detection's reports `sikemux-pty`'s.
- **`sikemux-core` builds on them.** It adds what only the desktop does: finding, starting
  and upgrading the core on this machine, and the host's checks of a join ticket.
  `sikemux-pty` takes its wire types from `sikemux-wire`.
- **Neither crate joins `workspace-hack`.** hakari leaves them out, so the desktop app's
  dependencies never reach the phone's lockfile entries.
- **A request the phone makes is a method of the core, called by name.** The wire format
  has one `Call { method, params }` request answered with JSON. The methods live in the
  core's server (`crates/sikemux-core/src/server/calls.rs`) and the phone apps call them
  through the bridge's `call` and `call_to_file`, so a new request needs no wire or UniFFI
  bridge change. A method a released app calls is never removed or renamed, as the accounts
  API's `/v1` only grows. `call_to_file` writes a file in the answer to disk from Rust, so
  large answers never cross the UniFFI boundary in memory.
- **The phone's Rust is transport.** Neither crate does anything with the data it carries.
- **The core owns what the data means; clients own only how it is shown.** The core reads
  every agent's own messages and sends what a client draws: a chat folded into rows with
  stable ids (its turns, folds, timings, tool calls read once, letters from other agents,
  subagents), each agent's status and roll-ups, questions and where they stand, and the
  agent catalog. It sends changes, not snapshots: rows appended, text written on, fields
  set, rows taken back, a window of the latest rows when a client opens a chat, earlier
  pages on demand, and what a client missed when it comes back with a mark. Clients keep
  one store of that view, apply the changes and draw it, with only their own words, icons,
  formatting, path display and markdown drawing. No client reads an agent's messages, folds
  events or keeps a second copy of the core's logic, so the Mac, the phone, the notch and the
  web all show the same thing from the same data.

## Consequences

- Changes to the core's server, its chat drivers, the harness, the terminal engine and the
  desktop's dependencies no longer change the phone's Rust library. Only a change to the
  wire format, the client, `sikemux-mobile` or a dependency they share rebuilds it.
- Changing what a client draws does not rebuild `sikemux-mobile` either. Before `sikemux-view`
  was split out, 54 of the 276 commits to these crates in five weeks touched only types the
  phone's Rust never reads.
- The device view is the one large message the core writes from a typed value and clients
  read as text. `encode_device_view` and `device_view_json` agree on its frame, so neither
  side builds a JSON tree for it: the bytes are what `Event::DeviceView` declares.
- What the phone shows of a host crosses the bridge as the core's own JSON: a chat's view
  and its changes, the device view and the host's info, decoded by Swift in `mobile/ios`
  and Kotlin in `mobile/android` from generated wire types (`scripts/generate-wire-types.mjs`).
  Only what the Rust client acts on itself, such as a chat's place in its feed, stays a typed
  UniFFI record.
- A feature that changes what a chat or an agent means changes the core, once, and every
  client follows. One that changes how it looks changes each client that shows it.
- A new request becomes a method of `Call` rather than a new request type in `sikemux-wire`
  or a new bridge method.
- `scripts/check-phone-deps.mjs` (`pnpm phone-deps:check`) pins the crate boundary, so a new
  dependency from `sikemux-wire`, `sikemux-client` or `sikemux-mobile` on `sikemux-core`,
  `sikemux-pty` or `workspace-hack` fails CI.

## Alternatives considered

- **Feature logic in TypeScript the phone shares with the Mac.** The first form of this
  decision. Rejected on 2026-10-21: only clients that run that TypeScript could use it,
  the notch and a GPUI desktop and web cannot, and each client folded the same events
  again, holding a whole chat's raw events to do it.

- **Putting the server behind a Cargo feature.** Rejected: the fingerprint hashes a
  crate's whole folder, so the phone's runtime would still change with every server edit.
- **Counting only the files the phone compiles.** Rejected: knowing them needs a build,
  and the fingerprint is worked out without one, on a Linux runner.

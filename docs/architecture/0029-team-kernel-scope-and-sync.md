# ADR 0029: Multi-Human Team Plan Kernel Scope and Sync

- Status: Accepted
- Decision date: 2026-12-03

## Context

ADR 0028 separates Sikemux into a thin Rust kernel and a model-owned substrate. On a single machine, one person owns every credential, checkout, rule, and agent. Under the Team Plan, multiple humans collaborate on the same repositories, share org standards, and observe or interact with each other's agent runs across separate machines.

The existing org memory sync (`crates/sikemux-core/src/server/memory/org.rs`) packs an entire project's org memory store into a single 60 KB encrypted org-vault entry. That design hits a hard size ceiling, causes coarse write contention when several teammates update notes concurrently, and cannot carry project memory trees, shared skills, or room artifacts. At the same time, sharing rooms across teammates introduces a security boundary: a teammate's message or agent must never gain access to the local user's private Vault, personal rules, or local shell authority.

## Decision

Extend the Path B Agent Kernel for multi-human Team Plan collaboration with explicit principal boundaries, three scopes, hybrid Git + LWW-CRDT sync, and pull-on-turn / host-pays Team rooms.

### 1. Non-Transitive Principal Authority (`LocalPerson` vs. `Teammate`)

The kernel enforces a strict principal hierarchy outside model context:

- **`LocalPerson`** — The authenticated human operating this Sikemux host (Mac or paired phone). Holds full local capability: personal Vault, personal memory, local checkouts, `ask` approvals, and `git_commit` landing.
- **`Teammate`** — Another authenticated member of the same organization. Can post signed messages in shared Team rooms, contribute to org-scoped memory/skills according to org role (`Member`, `Admin`, `Owner`), and inspect shared room artifacts.
- **`Agent`** — Always executes under a single sponsoring principal (`LocalPerson` on this host, or a remote `Teammate` on theirs).

Authority is **non-transitive**:

- A `Teammate` (or a `Teammate`'s agent) can never invoke `LocalPerson`-only capabilities, read `LocalPerson`'s personal Vault or personal memory, trigger unapproved local tool execution, or satisfy a `LocalPerson` `ask` gate.
- Kernel message envelopes stamp verified sender identity and principal class (`LocalPerson`, `Teammate`, `Agent`) so both Rust capability checks and the reading model can distinguish local instructions from teammate input.

### 2. Three Scopes: Personal, Project, Org

Every piece of substrate state belongs to exactly one scope:

| Scope | Visibility | Sync & Backing Store | Examples |
| --- | --- | --- | --- |
| **Personal** | `LocalPerson` only | Personal sync (`mods/sync/personal.rs`), encrypted per user | Personal rules, personal Vault refs, private skill overrides |
| **Project** | Repo collaborators | Git (`.sikemux/space/memory/`, versioned with code) | Project Model Memory Tree (`index.md` + topic notes), specs, repo-committed skills |
| **Org** | Org members (role-gated) | Org-scoped `mods/data.rs` LWW-CRDT + encrypted blobs | Org standards, org skills, promoted rules, Team room pointers & receipts |

Personal state is never promoted into Project or Org scopes automatically, and secret/PII barriers run before any Project or Org write.

### 3. Hybrid Git + Org `mods/data.rs` LWW-CRDT and Encrypted Blobs

Supersede the 60 KB single-entry org memory blob (`memory/org.rs`) with a two-tier storage and sync model:

1. **Git for code-coupled Project substrate:** The Project Model Memory Tree (`.sikemux/space/memory/`) lives in the repository so memory evolves on branches, is reviewed alongside code in PRs, and stays consistent with `HEAD` without a parallel sync engine.
2. **Org-scoped `mods/data.rs` LWW-CRDT + content-addressed encrypted blobs for dynamic Org state:** Structured org entries (rules, promotion states, tombstones, room metadata, verifier receipts) are stored as fine-grained documents in org-scoped `mods/data.rs` collections with last-write-wins (LWW) CRDT conflict resolution per document, eliminating whole-store overwrite races. Larger payloads (rendered pages, snapshots, attachments) are stored as content-addressed encrypted blobs referenced by digest from CRDT documents, removing the 60 KB single-entry wall while preserving end-to-end org encryption.

### 4. Pull-on-Turn and Host-Pays Team Rooms

Multi-human rooms avoid broadcast fan-out and remote-execution ambiguity:

- **Pull-on-turn:** Team rooms are append-only signed logs. An agent reads new room entries when it starts or resumes a turn (or when explicitly mentioned/triggered by its own host's wake policy), rather than pushing every room message as a live wake into every teammate's idle agents.
- **Host-pays execution and billing:** Each teammate's host runs and pays for its own agents using its own model accounts and enforces its own local capability sandbox. Remote teammates see signed outputs, diffs, and shared artifacts in the room; no teammate can silently spend another teammate's quota or run commands on another teammate's machine.

### 5. Additive Agent Rooms Compatibility

Team rooms and org CRDT sync build **additively** on existing Agent Rooms, `sikemux-calls`, and `sikemux-wire`:

- Existing single-host agent messaging (`agent_send`, `agent_read`, `agent_list`) and Playbook views keep working unchanged for solo users and offline workspaces.
- Phone clients (`sikemux-mobile`) continue to speak the existing `Request::Call` JSON protocol; new Team room metadata and scope tags ride inside existing JSON envelopes so no breaking wire bump or store-forced mobile rebuild is needed until a phone UI explicitly acts on them.

## Consequences

- **Positive:**
  - Removes the 60 KB org memory ceiling and eliminates coarse single-blob merge conflicts.
  - Prevents cross-human privilege escalation and prompt-injected credential theft across teammates.
  - Keeps token spend predictable (host-pays) and avoids multi-host wake storms (pull-on-turn).
  - Keeps solo usage fast, local-first, and Git-native with zero required cloud dependency.
- **Negative / Trade-offs:**
  - Teams must treat `.sikemux/space/memory/` like source code (reviewing changes in PRs and keeping secrets out via the kernel linter).
  - Migrating existing org memory stores from the legacy 60 KB vault entry to org-scoped `mods/data.rs` documents requires a one-time read-and-promote migration path in Phase 2/3 when org CRDT collections ship.

## Alternatives considered

- **Raise the single org-vault blob cap (e.g. 60 KB → 1 MB):** Still suffers from whole-blob write contention, poor diffing, and unnecessary re-encryption/re-upload of unchanged entries on every edit.
- **Centralized cloud agent runtime for Team rooms:** Simplifies shared execution, but breaks Sikemux's local-first architecture, complicates private repo/localhost/Vault access, and shifts billing away from each member's own model subscriptions.
- **Push-broadcast wakes to all room members:** Causes quadratic token burn and surprise background runs across teammates' machines whenever a shared room is active.

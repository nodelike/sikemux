# ADR 0028: Thin Agent Kernel and Model-Owned Substrate

- Status: Accepted
- Decision date: 2026-12-03

## Context

Sikemux grew a large cognitive layer inside Rust alongside its process, terminal, and UI runtime:

- `crates/sikemux-core/src/server/memory/dream.rs` (~2,100 lines) ran stop-word, cue-word, and overlap heuristics on a background timer to merge, retire, pin, and flag agent notes.
- `crates/sikemux-core/src/server/chief.rs` hardcoded multi-paragraph delegation coaching (`SEAT`) inside the core binary.
- `crates/sikemux-corekit/src/cli/manifest.rs` injected a long wall of behavioral workflow tips on every MCP connection.
- `crates/sikemux-chat/src/server/chat/{cap.rs,rotation.rs,handoff.rs}` enforced fixed character and token constants (`RULES_SHARE = 2_500`, `FULL_TOKENS = 120_000`, `BUDGET_TOKENS = 16_000`), slicing rules mid-word and forcing premature rotations as model windows grew from 200K to 1M+ tokens.

This fails as models improve. Heuristic text-consolidation rules cannot match frontier models at judging relevance or contradiction, hardcoded behavioral prompts freeze workflow design behind Rust releases, and fixed character walls throttle larger windows while fragmenting prompt caches. At the same time, security, authority, secret isolation, workspace integrity, and deterministic verification cannot be delegated to prompts — models can be prompt-injected or mistaken.

## Decision

Adopt **Path B: Thin Agent Kernel + Model-Owned Substrate**.

Rust owns **physics, security, authority, transport, and deterministic verification**. Models own **cognition, memory curation, delegation style, and workflow choreography** through files in the project and editable Skills.

### 1. Kernel vs. Model-Owned Boundary

| Concern | Owner | Mechanism |
| --- | --- | --- |
| Credentials, secrets, PII barriers | Kernel (Rust) | Vault blind-fill, `may_hold_secret` / `may_hold_pii`, non-prose `vault_request` |
| Human approval & identity | Kernel (Rust) | Signed sender tags, `ask` cards, `git_commit` ownership & landing gates |
| Process, browser, simulator lifecycle | Kernel (Rust) | Process supervision, port ownership, clean teardown |
| Memory structure, curation, synthesis | Model | Markdown tree in `.sikemux/space/memory/` with `index.md` |
| Delegation & workflow coaching | Model + User | Editable default Skills (`sikemux-chief`, `sikemux-workflows`) |
| Staleness & link hygiene | Kernel (Rust, zero-LLM) | Git-diff code anchors, deterministic broken-link & secret linters |

### 2. Four Orthogonal Kernel Primitives

The kernel exposes four minimal, composable primitives instead of bespoke cognitive engines:

1. **Shared Space** — A clean local substrate per project (`.sikemux/space/`), starting with the Project Model Memory Tree (`.sikemux/space/memory/` + `index.md` capped at 200 lines) and a zero-LLM linter that flags broken links, oversized indexes, and accidental secrets. Models read, organize, and prune Markdown files directly; the kernel keeps pointers fresh and guards against secret leaks.
2. **Signed Rooms and Wake Bus** — Append-only message rooms carrying cryptographically attested sender identities and principal classes, paired with reactive event triggers (`process`, `ci`, `agent`, timers) so agents wake on real events instead of polling or background heuristic loops.
3. **Spec and Verifier Ledger** — One signed, hash-chained **Kernel Spec Ledger** (`crates/sikemux-core/src/server/memory/spec.rs`) unifying `Person Rules` and `Decisions` in a single canonical store with signer attribution (`LocalPerson | OrgAdmin | Agent`), a deterministic cache-stable `prefix_hash`, and mid-session delta streaming (`delta_since`) so active agent prompt prefixes remain byte-identical while Playbook reads both rules and decisions from one ledger (keeping `sikemux-mobile` wire/`Call` compatibility intact). Paired with declarative goals and deterministic verifiers (exit codes, git diffs, code-anchored staleness checks, generated-doc checks) — verification results come from executed checks, never from an LLM guessing in the kernel.
4. **Capability Sandbox** — Isolated worktrees (`checkout: "own"`), scoped commits (`git_commit`), Vault blind-fill, and non-prose human gates enforced outside the model's context window.

### 3. Ten Hard Kernel Invariants (Enforced in Rust Outside Context)

These invariants are never left to prompt compliance:

1. **Non-prose human and credential boundaries:** Missing secrets go through `vault_request` and `vault_fill`; human decisions and logins go through `ask` / `sign_in`.
2. **Secret and PII barrier:** Secrets and PII are never persisted into shared memory, briefs, or synced artifacts (`may_hold_secret` / `may_hold_pii`).
3. **Cryptographic identity and non-transitive authority:** The kernel stamps sender identity and principal class on every message and RPC; an agent cannot spoof `LocalPerson` or escalate authority.
4. **Workspace and landing isolation:** Agents work in assigned checkouts, commit only lines they wrote via `git_commit`, and pass through the project's landing policy before touching `main`.
5. **Process, browser, and simulator supervision:** The kernel owns child process trees, desk browser tabs, and simulator sessions so nothing leaks on cancel or crash.
6. **Thin client wire boundary:** `sikemux-wire` and `sikemux-client` remain data and transport only; the core owns state folding (ADR 0010) and `sikemux-mobile` stays decoupled from core internals.
7. **Prompt-cache prefix stability and clean window budgets:** Pinned system/brief prefixes remain byte-stable across turns; compaction, rotation, and handoff budgets scale as percentages of the active model's context window and clip on line/word boundaries with explicit clipped counts rather than mid-word cuts.
8. **Enforced tool refusals:** When a kernel gate refuses an action, the refusal is enforced at the RPC/process boundary, not merely advised in prose.
9. **Zero-LLM kernel verification:** Kernel checks (code-anchored staleness, broken-link linting, secret scanning, test/clippy verifiers) are strictly deterministic.
10. **Auditable state ledger:** Decisions, lands, asks, and verification outcomes are recorded by the kernel independently of model summaries.

### 4. Behavioral Scaffolding Moves to Editable Default Skills

- **`@Chief` remains the default out-of-the-box experience.** `chief.rs` retains only the minimal kernel identity and routing contract (`@Chief` is the project's chief; the person talks to it; other agents report to it). All behavioral delegation coaching moves into an editable default Skill (`sikemux-chief`), seeded once into `<data_dir>/skills/sikemux-chief/SKILL.md` if missing and never overwritten on restart. Users and teams can customize `@Chief`'s behavior by editing that Skill without recompiling Sikemux.
- **Workflow coaching moves out of `manifest.rs`.** `instructions_for` retains only hard tool-gateway and safety contracts; general workflow habits move into an editable default Skill (`sikemux-workflows`).
- **`memory/dream.rs` is deleted.** Heuristic background dreaming is removed. Deterministic code-anchored staleness (`anchor_for`, `check_stale`) stays as a lightweight zero-LLM verifier.

## Consequences

- **Positive:**
  - Removes ~2,000+ lines of fragile text-heuristic Rust and shrinks always-injected prompt bloat.
  - Automatically benefits from larger context windows and smarter frontier models without code changes.
  - Gives power users and teams full control over `@Chief` and agent workflows via plain Markdown Skills and `.sikemux/space/memory/`.
  - Eliminates mid-word rule truncation and preserves prompt-cache hit rates.
- **Negative / Trade-offs:**
  - Agents must explicitly maintain `.sikemux/space/memory/` when they want durable project notes beyond structured Playbook rules.
  - Editable default Skills seeded to disk will not automatically receive prose updates for users who already customized them; updates are opt-in or surfaced cleanly when needed.

## Alternatives considered

- **Path A (Richer Rust Cognitive Engine):** Keep `dream.rs` and add an LLM-backed consolidation loop, semantic chunking, and hardcoded orchestration state machines in Rust. Rejected because it duplicates model capabilities inside the binary, multiplies token cost on background loops, and fights model improvements.
- **Path C (Unconstrained File Drop):** Remove Playbook, Vault gates, and structured rooms altogether and rely solely on raw Markdown files and prompts. Rejected because prompt instructions cannot enforce secret isolation, workspace ownership, mobile protocol folding, or non-transitive multi-human authority.

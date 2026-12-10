<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Native Rust workspace for running AI coding agents in parallel.

**Run Claude Code, Codex, Gemini (Antigravity), and OpenCode side by side on macOS, Linux, and Windows, using your own subscriptions, with a ~32 MB GPUI desktop app and native iOS and Android companions.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#install)
[![Native Rust, ~32 MB](https://img.shields.io/badge/native%20Rust-~32%20MB-d97757?logo=rust&logoColor=white)](#why-it-feels-fast)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Install](#install)** · **[Docs →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)** · **[iPhone App](https://apps.apple.com/app/sikemux/id6819588876)**

<sub>English · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

</div>

```bash
# macOS (Homebrew)
brew install --cask nodelike/tap/sikemux

# macOS & Linux (desktop app, or headless server with --host)
curl -fsSL https://sikemux.com/install | sh

# Windows (PowerShell + Scoop, or download -setup.exe from Releases)
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket; scoop install sikemux/sikemux
```

<div align="center">

<img src="docs/assets/readme/hero.webp" alt="Looping demo of Sikemux's native Rust GPUI workspace switching between the New Chat composer canvas and an active @Wren agent session beside the built-in WebKit browser, multi-host rails, and live quota bars" width="100%">

</div>

## Every agent you already pay for

<p align="center">
  <img src="docs/assets/readme/agents/claude.svg" width="32" height="32" alt="Claude Code" title="Claude Code">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/codex.svg" width="32" height="32" alt="Codex" title="Codex">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/antigravity.svg" width="32" height="32" alt="Antigravity" title="Antigravity">&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/opencode-dark.svg"><img src="docs/assets/readme/agents/opencode-light.svg" width="32" height="32" alt="OpenCode" title="OpenCode"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/grok-dark.svg"><img src="docs/assets/readme/agents/grok-light.svg" width="32" height="32" alt="Grok" title="Grok"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/hermes-dark.svg"><img src="docs/assets/readme/agents/hermes-light.svg" width="32" height="32" alt="Hermes" title="Hermes"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/pi-dark.svg"><img src="docs/assets/readme/agents/pi-light.svg" width="32" height="32" alt="Pi" title="Pi"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/omp.svg" width="32" height="32" alt="OMP" title="OMP">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/muse.svg" width="32" height="32" alt="Muse" title="Muse">
</p>

<p align="center"><b>Claude Code</b> · <b>Codex</b> · <b>Antigravity</b> · <b>OpenCode</b> · <b>Grok</b> · <b>Hermes</b> · <b>Pi</b> · <b>OMP</b> · <b>Muse</b></p>

<p align="center">Each runs on its native driver with your existing plan. OpenCode adds every provider it supports (including free models), and any other ACP (Agent Client Protocol) agent can be added manually.</p>

## What it does

<table>
<tr>
<td width="44%" valign="middle">
<h3>@Chief &amp; Parallel Worktrees</h3>
<p>Give <code>@Chief</code> a task and let it split the work across Claude, Codex, and Gemini workers in isolated git worktrees with their own dev ports. Watch every branch and status in one live rail tree, or open any worker's chat.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief splitting checkout fixes across Claude, Codex, and Gemini workers in isolated git worktrees beside the live agent tree" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Cross-Harness Context Handoff</h3>
<p>Hit a rate limit mid-fix or want another model to verify a patch? Hand a live thread between Claude Code, Gemini (Antigravity), Codex, and OpenCode inside the same chat with full context intact, or resume work via Git-backed Baton Handoffs.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="Looping demo of a live chat thread handing off context from claude-opus-5-5 to Gemini 4 Neon (High) to add property tests" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Phone Story Deck &amp; E2EE Remote Control</h3>
<p>Link your Mac, Linux boxes, and SSH hosts into one workspace. Triage agent asks on the native iOS and Android Story Deck, track live status via Live Activities and HyperIsland without notification bursts, and take over a desktop browser tab from your phone over end-to-end encrypted QUIC.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Phone</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Hosts →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Looping demo of the native iPhone companion cycling through Story Deck approvals, Agents, Asks, Multi-Host projects, and @Chief chat over E2EE QUIC" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook Notch Island</h3>
<p>Native SwiftUI island in the MacBook notch showing running agents, pending questions, and one-click Allow/Deny permissions from any app without switching windows.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Looping demo of the native MacBook notch island showing live running agents, pending asks, one-click command permission approval, and finished notifications" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>One Memory, Every Agent</h3>
<p>Rules, Decisions, and Knowledge live in one Playbook shared across Claude Code, Codex, Antigravity, and OpenCode. Notes survive compaction, restarts, and handoffs, with Git-anchored staleness checks and deterministic memory linting.</p>
<p><a href="https://docs.sikemux.com/agents/memory">Memory</a> · <a href="https://docs.sikemux.com/agents/playbook">Playbook →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/memory"><img src="docs/assets/readme/memory.webp" alt="Playbook Rules view with the deterministic memory lint strip, personal and project rules, @Chief promotion offers, and code-anchored staleness pills shared across every harness" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Chat UI or Raw Terminal</h3>
<p>Switch any Claude Code or Codex session between Sikemux's Chat UI and the CLI's own terminal TUI in one click. Your unsent draft and full conversation stay intact.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="The same @Wren agent session shown in both Sikemux GUI chat mode and raw Claude Code terminal TUI mode" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>All Accounts &amp; Live Limits</h3>
<p>Watch live session and weekly quota bars across every Personal, Work, and Team account you add (Claude, Codex, Antigravity, and more) so you can shift work before hitting a cap.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Limits</a> · <a href="https://docs.sikemux.com/agents/supported">Supported Agents →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Live session and weekly quota bars across Personal, Work, and Team Claude accounts, Codex Pro, and Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Built-In Browser &amp; Profiles</h3>
<p>Each agent gets a native WebKit browser beside its chat, with separate signed-in profiles for Work, Personal, and QA. Agents drive tabs in parallel, read console and network logs, and keep your sessions logged in.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Browser Profiles</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Live built-in WebKit browser beside @Wren chat with the Browser Profiles switcher showing Default, Work, Personal, and Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Connectors &amp; Remote MCP</h3>
<p>Built-in tools for GitHub, GitLab, Bitbucket, Linear, Jira, Slack, AWS, Cloudflare, Vercel, SigNoz, Rundeck, PostHog, and databases (with read-only locks), plus 26 one-click Remote MCP servers with per-server trust levels (Read-Only, Confirm Writes, Trusted).</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Connectors →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Connected native services (Cloudflare, Postgres, AWS, Jira, Slack, SigNoz) alongside 26 one-click Remote MCP servers with Read-Only, Confirm Writes, and Trusted levels" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Encrypted Vault (Blind-Fill)</h3>
<p>Store logins, 2FA codes, API keys, cards, and 1Password <code>op://</code> references encrypted locally with AES-256-GCM. Agents blind-fill browser forms only after your approval without seeing raw values. <em>(Nightly builds)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">The Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Encrypted Vault storing 1Password references, sealed AWS deploy keys, and masked Stripe logins for zero-exposure blind autofill" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Interactive Artifacts</h3>
<p>Agents render live HTML dashboards, latency charts, architecture diagrams, and UI mockups in a tab beside the chat so you can inspect real data, pin results, or share a link.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Interactive Checkout p95 latency SigNoz dashboard artifact opened in a tab beside @Wren chat" width="100%"></a>
</td>
</tr>
</table>

## Why it feels fast

- **Native Rust and GPUI, not Electron.** Signed macOS DMG is ~32 MB with no bundled Chromium. Typing, scrolling, and diffs stay responsive with dozens of agents streaming at once.
- **Nothing stops when you quit.** Terminals, agents, and dev servers run inside the background core and reconnect where you left off.
- **Full local workbench.** Native code editor, terminals, Git diffing, project search, `@` agent / `#` issue / `!` PR / `+` file mentions, and 450+ themes in one window.
- **Direct E2EE P2P for multi-host and teams.** Your Mac, headless Linux servers, iOS/Android phones, and connected teammates' agents talk over end-to-end encrypted QUIC (`iroh`). Share polyrepo projects with per-teammate trust handshakes and forward asks, artifacts, chats, or screenshots in one click while keeping code, tasks, and rules off our servers.

## Install

**macOS** (Apple Silicon, macOS 11+): download the ~32 MB `.dmg` from [Releases](https://github.com/nodelike/sikemux/releases/latest), or install via Homebrew or the shell script:

```bash
brew install --cask nodelike/tap/sikemux
```

**Linux** (x86_64 and arm64, Ubuntu 22.04+, Debian 12+, Arch, or AppImage): the script picks `.deb`, Arch, or AppImage (all are also on [Releases](https://github.com/nodelike/sikemux/releases/latest)). The same line works on macOS.

```bash
curl -fsSL https://sikemux.com/install | sh
```

On a headless Linux server, install just the background core:

```bash
curl -fsSL https://sikemux.com/install | sh -s -- --host
```

**Windows** (10 22H2+, x64 and arm64): download `-setup.exe` from [Releases](https://github.com/nodelike/sikemux/releases/latest), or install with [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

The Windows installer is not code-signed yet, so SmartScreen may warn: choose **More info**, then **Run anyway**.

**Phone**: [iPhone on the App Store](https://apps.apple.com/app/sikemux/id6819588876). The native Kotlin/Compose Android app is in Google Play testing (beta) and not public yet.

## Is it free?

Yes. Sikemux is free and MIT-licensed, and requires no account on your local machine. It runs the Claude Code, Codex, Antigravity, and other subscriptions you already pay for, or free models through OpenCode. We do not resell models or take a cut.

**How does it stay sustainable?** Nothing is for sale today. If we charge later, it will be for things that cost us money to run: hosted agent machines, sync across machines, and team org features. The desktop app stays free and MIT-licensed.

## Build from source

Requires [Rust](https://www.rust-lang.org/tools/install), Node.js 22+, and [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the repo layout and checks.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/). See our [Code signing policy](https://sikemux.com/code-signing-policy) for build provenance, signing roles, and our [Privacy policy](https://sikemux.com/privacy).

## License

[MIT](LICENSE) © nodelike. "Sikemux" and its logo are trademarks of nodelike.

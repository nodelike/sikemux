<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### One fast workspace for all your projects and AI coding agents.

**Run Claude Code, Codex, Antigravity, and more side by side — using your own subscriptions, with a built-in browser, MacBook notch island, and native phone apps.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#install)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#why-it-feels-fast)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Download](#install)** · **[Docs →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>English · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Sikemux native Rust workbench showing an agent fixing checkout rounding beside a live built-in browser and @Chief orchestrating parallel workers" width="100%">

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

<p align="center">Each runs on its own native driver with your existing plan. OpenCode brings every provider it supports, free models included, and any other ACP (Agent Client Protocol) agent can be added by hand.</p>

## Harness-agnostic memory

Set a rule once and every agent follows it—whether it's **Claude Code**, **Codex**, **Antigravity (Gemini)**, **OpenCode**, or any other harness. Sikemux keeps one durable memory outside each CLI's own store, managed in each project's **Playbook**.

- **Shared Rules, Decisions, and Knowledge.** Project rules, standing decisions, and FTS5-retrieved knowledge follow the repository across every worktree and harness. Personal rules and facts follow you across every project with end-to-end encrypted cross-host sync.
- **Survives compaction, restarts, and handoffs.** Rules are pinned in system instructions and re-injected automatically after context compaction, session restarts, and mid-thread cross-agent handoffs—so long threads and model switches never drift.
- **Playbook Dreaming and code-anchored staleness.** Notes anchor to the repo paths they reference; when code moves or a path/port check fails, stale notes stay out of briefs automatically. Idle background Dreaming merges duplicate agent notes, retires stale ones, and flags contradictions with a full undo log—without touching your own rules.

[Memory](https://docs.sikemux.com/agents/memory) · [Playbook →](https://docs.sikemux.com/agents/playbook)

## Features

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief &amp; Parallel Worktrees</h3>
<p>Give <code>@Chief</code> a goal and let it split the work across Claude, Codex, and Gemini workers in isolated git worktrees with their own ports. Track every branch and status in one live rail tree, or jump into any worker's chat.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief splitting checkout fixes across Claude, Codex, and Gemini workers in isolated git worktrees beside the live agent tree" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>One Memory, Every Agent</h3>
<p>Rules, Decisions, and Knowledge live in one Playbook shared across Claude Code, Codex, Antigravity, and OpenCode—surviving compaction, restarts, and handoffs, with quiet background Dreaming (<em>Nightly</em>) to merge duplicates and retire stale notes.</p>
<p><a href="https://docs.sikemux.com/agents/memory">Memory</a> · <a href="https://docs.sikemux.com/agents/playbook">Playbook →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/memory"><img src="docs/assets/readme/memory.webp" alt="Playbook Rules view with the quiet Dreaming strip, personal and project rules, @Chief promotion offers, and code-anchored staleness pills shared across every harness" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Chat UI or Raw Terminal</h3>
<p>Flip any Claude Code or Codex session between Sikemux's clean Chat UI and the agent's own native terminal TUI in one click—your unsent draft and full conversation come right along with you.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="The same @Wren agent session shown in both Sikemux GUI chat mode and raw Claude Code terminal TUI mode" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Hand Off Across Agents</h3>
<p>Hit a rate limit mid-fix or want another model's take? Hand a live conversation from Claude to Gemini, Codex, or OpenCode with full context intact—right inside the same thread.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="A live chat thread showing a Context handoff divider from claude-opus-5-5 to Gemini 4 Neon continuing with property tests" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>All Accounts &amp; Live Limits</h3>
<p>Track live session and weekly quota bars across every Personal, Work, and Team account you've added—Claude, Codex, Antigravity, and more—so work shifts before hitting a wall.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Limits</a> · <a href="https://docs.sikemux.com/agents/supported">Supported Agents →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Live session and weekly quota bars across Personal, Work, and Team Claude accounts, Codex Pro, and Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Built-In Browser &amp; Profiles</h3>
<p>Every agent gets a native WebKit browser right beside its chat, with separate signed-in profiles for Work, Personal, and QA. Agents drive tabs in parallel, read console and network logs, and never ask you to re-login.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Browser Profiles</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Live built-in WebKit browser beside @Wren chat with the Browser Profiles switcher showing Default, Work, Personal, and Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook Notch Island</h3>
<p>Live agent activity, pending approvals and questions, and one-click permissions sit right in your MacBook notch—allow a command or answer a question from any app without breaking flow.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Animated MacBook notch island showing @Otter permission approval, compact live status, and finished notification in the macOS menu bar" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Connectors &amp; Production Gates</h3>
<p>Native tools for GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck, and your databases—using your own sign-in, with approval gates on production writes.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Connectors</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Production Gates →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Connected Cloudflare, Database, GitHub, Jira, Linear, and Slack integrations paired with a live production deployment approval gate" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Encrypted Vault (Blind-Fill)</h3>
<p>Store logins, 2FA codes, API keys, cards, and 1Password <code>op://</code> references encrypted locally with AES-256-GCM. Agents blind-fill browser forms through your approval gate without ever seeing raw secrets. <em>(Nightly builds)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">The Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Encrypted Vault storing 1Password references, sealed AWS deploy keys, and masked Stripe logins for zero-exposure blind autofill" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Interactive Artifacts</h3>
<p>Agents build live HTML dashboards, latency charts, architecture diagrams, and visual UI mockups right in a tab—inspect real data beside the chat, pin what matters, or share with a link.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Interactive Checkout p95 latency SigNoz dashboard artifact opened in a tab beside @Wren chat" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Native Phone Apps &amp; Multi-Host</h3>
<p>Link your Mac, Linux servers, and SSH hosts into one workspace. Get pinged on native iPhone and Android apps when an agent needs your approval, answer approval asks, and keep shipping from your pocket.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Phone</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Hosts →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Native iPhone app showing pending Asks for MacBook Pro over a multi-host desktop workspace with linked Mac and Linux hosts" width="100%"></a>
</td>
</tr>
</table>

## Install

**macOS** (Apple Silicon, macOS 11+): download the `.dmg` from [Releases](https://github.com/nodelike/sikemux/releases/latest), or

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 and arm64): the `-setup.exe` from [Releases](https://github.com/nodelike/sikemux/releases/latest), or [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

The installer isn't code-signed yet, so SmartScreen may warn: choose **More info**, then **Run anyway**.

**Linux** (x86_64 and arm64): the script picks the `.deb`, the Arch package or the AppImage, all also on [Releases](https://github.com/nodelike/sikemux/releases/latest).

```bash
curl -fsSL https://sikemux.com/install | sh
```

The same line installs on a Mac. On a headless server, install just the core with `sh -s -- --host`.

**Phone**: [iPhone on the App Store](https://apps.apple.com/app/sikemux/id6819588876). Android is in Google Play testing (beta) and not public yet.

## Why it feels fast

- **Native Rust, not a browser in a box.** GPU-rendered with GPUI, about 30 MB to download—no Electron, no bundled Chromium, and stays snappy with dozens of agents streaming at once.
- **Nothing stops when you quit.** Terminals, agents, and dev processes keep running in the background core and come right back where you left them.
- **A real workbench around it.** Native code editor, terminals, Git diffing, project search, `@` agent / `#` issue / `!` PR / `+` file mentions, and 450+ themes—all without leaving the window.

## Is it free?

Yes. Sikemux is free and MIT-licensed, and needs no account on your own computer. It runs the Claude Code, Codex, Antigravity, and other subscriptions you already pay for—or free models if you have none. We don't resell models or take a cut.

**How does it stay alive?** Nothing is for sale today. Sikemux is built by people who use it all day. If we charge later, it will be for things that cost us money to run, such as hosted agent machines, sync between your computers, and team features. The app you download stays free and MIT, and the license means nobody can take that back, us included.

## Build from source

Needs [Rust](https://www.rust-lang.org/tools/install), Node.js 22+ and [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the layout and checks.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/). See our [Code signing policy](https://sikemux.com/code-signing-policy) for build provenance, signing roles, and our [Privacy policy](https://sikemux.com/privacy).

## License

[MIT](LICENSE) © nodelike. "Sikemux" and its logo are trademarks of nodelike.

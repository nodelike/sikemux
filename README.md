<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="280">
</picture>

### A 30 MB native Rust app for Claude Code, Codex, Antigravity and your whole agent team.

**Zero Electron. Your own subscriptions. A MacBook notch island and native phone apps.**

_Own your software factory._

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#install)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#why-it-feels-fast)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

<sub>English · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<h3><a href="#install"><ins>Download Sikemux</ins></a> &nbsp;·&nbsp; <a href="https://docs.sikemux.com"><ins>Docs →</ins></a> &nbsp;·&nbsp; <a href="https://sikemux.com/?utm_source=github&utm_medium=readme"><ins>sikemux.com</ins></a></h3>

<img src="docs/assets/readme/hero.webp" alt="Sikemux with @Chief orchestrating parallel agents across worktrees on a native GPU-rendered Rust workbench" width="100%">

</div>

## Every agent you already pay for

<table align="center">
<tr>
<td align="center" width="88"><img src="docs/assets/readme/agents/claude.svg" width="36" height="36" alt=""><br><sub><b>Claude&nbsp;Code</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/codex.svg" width="36" height="36" alt=""><br><sub><b>Codex</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/antigravity.svg" width="36" height="36" alt=""><br><sub><b>Antigravity</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/opencode-dark.svg"><img src="docs/assets/readme/agents/opencode-light.svg" width="36" height="36" alt=""></picture><br><sub><b>OpenCode</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/grok-dark.svg"><img src="docs/assets/readme/agents/grok-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Grok</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/hermes-dark.svg"><img src="docs/assets/readme/agents/hermes-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Hermes</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/pi-dark.svg"><img src="docs/assets/readme/agents/pi-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Pi</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/omp.svg" width="36" height="36" alt=""><br><sub><b>OMP</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/muse.svg" width="36" height="36" alt=""><br><sub><b>Muse</b></sub></td>
</tr>
</table>

<p align="center">Each runs on its own native driver, signed in with your own plan. OpenCode brings every provider it supports, free models included, and any other ACP agent can be added by hand.</p>

## Features

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief &amp; Agent Fleet</h3>
<p>Hand <code>@Chief</code> a goal and let it split the work across parallel workers in isolated git worktrees. Follow every branch, tool call, and status in one live rail tree, or jump straight into any worker's chat.</p>
<p><a href="https://docs.sikemux.com/agents/chats/#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats/#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief orchestrating parallel Claude, Codex, and Antigravity workers in the live rail tree beside an active chat" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Hand Off Across Agents</h3>
<p>Hit a rate limit mid-fix or want another model's take? Hand the live conversation from Claude to Gemini, Codex, or OpenCode with full context intact—right inside the same thread.</p>
<p><a href="https://docs.sikemux.com/agents/chats/#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats/#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="A live chat showing a Context handoff divider from claude-opus-5-5 to Gemini 4 Neon continuing the fix" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Every Harness &amp; Live Limits</h3>
<p>Watch live session and weekly quota bars across every Personal, Work, and Team account you've added—Claude, Codex, Antigravity, and more—so work shifts before hitting a wall.</p>
<p><a href="https://docs.sikemux.com/agents/accounts/#limits">Limits</a> · <a href="https://docs.sikemux.com/agents/supported/">Supported Agents →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts/#limits"><img src="docs/assets/readme/limits.webp" alt="Live session and weekly quota bars across Personal, Work, Team Claude accounts, Codex, and Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Desk Browser &amp; Profiles</h3>
<p>Every agent gets a native WebKit desk browser with separate signed-in profiles for Work, Personal, and QA. Agents drive tabs in parallel, read console and network logs, and never ask you to re-login.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs/">Desk Tabs</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages/">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs/"><img src="docs/assets/readme/browser.webp" alt="Browser profiles settings with isolated Default, Work, Personal, and Staging QA profiles and per-profile agent access rules" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Encrypted Vault (Blind-Fill)</h3>
<p>Store logins, 2FA codes, API keys, cards, and 1Password <code>op://</code> references encrypted on your host. Agents blind-fill forms through your approval gate without ever seeing the raw secret. <em>(Nightly builds)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages/#the-vault">The Vault</a> · <a href="https://docs.sikemux.com/agents/secrets/">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages/#the-vault"><img src="docs/assets/readme/vault.webp" alt="Encrypted Vault storing 1Password references, sealed deploy keys, and masked logins that agents blind-fill without reading" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Connectors &amp; Production Gates</h3>
<p>Native tools for AWS, GitHub, GitLab, Bitbucket, Cloudflare, Jira, Linear, Slack, Vercel, SigNoz, Rundeck, and your databases—using your own sign-in, with Playbook approval gates on production writes.</p>
<p><a href="https://docs.sikemux.com/agents/connectors/">Connectors</a> · <a href="https://docs.sikemux.com/agents/playbook/#places">Production Gates →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors/"><img src="docs/assets/readme/connectors.webp" alt="Connectors panel with AWS, Bitbucket, Cloudflare, Database, Forgejo, and 14 native service integrations" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Interactive Artifacts</h3>
<p>Agents build live HTML dashboards, architecture diagrams, latency charts, and visual UI mockups right in a desk tab—compare options side by side, pin what matters, or share with a link.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages/#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages/#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="An interactive three-option UI mockup artifact opened in a Sikemux tab with Keep and Share controls" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook Notch Island</h3>
<p>Live agent activity, waiting asks, and one-click permission approvals sit right in your MacBook notch—allow a command or answer a question from any app without breaking flow.</p>
<p><a href="https://docs.sikemux.com/agents/chats/#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats/#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="The MacBook notch island showing an agent permission prompt with Deny, Always allow, and Allow buttons over the desktop" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Native Phone Apps &amp; Multi-Host</h3>
<p>Link your Mac, Linux servers, and SSH hosts into one workspace. Get pinged on native iPhone and Android apps when an agent needs a call, inspect artifacts, and keep shipping from your pocket.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone/">Phone</a> · <a href="https://docs.sikemux.com/getting-started/hosts/">Hosts →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone/"><img src="docs/assets/readme/phones.webp" alt="Native iPhone app showing live @Chief production approval calls centered over the multi-host desktop workspace" width="100%"></a>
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

**Phone**: [iPhone on the App Store](https://apps.apple.com/app/sikemux/id6819588876). Android is in Google Play testing and not public yet.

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

## License

[MIT](LICENSE) © nodelike. "Sikemux" and its logo are trademarks of nodelike.

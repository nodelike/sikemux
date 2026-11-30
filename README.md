<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### A 30 MB native Rust app for Claude Code, Codex, Antigravity and your whole agent team.

**Zero Electron. Your own subscriptions. A MacBook notch island and native phone apps.**

*Own your software factory.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#install)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#why-it-feels-fast)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

English · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Sikemux with an Antigravity agent at work, its chief's team in the rail" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Docs](https://docs.sikemux.com) · [Download](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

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

<p align="center">Each runs on its own native driver, signed in with your own plan. OpenCode brings the models of every provider it supports, free ones included, and any other ACP agent can be added by hand.</p>

## See it work

<table>
<tr>
<td width="50%" valign="top"><b>Hand a chat to another agent.</b> Out of Claude? The same chat carries on in Gemini, Codex or any other, with its context.<br><br><img src="docs/assets/readme/handoff.webp" alt="A Claude chat handed to Gemini 4 Neon, which carries on the fix" width="100%"></td>
<td width="50%" valign="top"><b>Every harness, every account.</b> Pick the agent, model and effort per chat, on whichever of your accounts has room.<br><br><img src="docs/assets/readme/models.webp" alt="The model menu switching from Claude to Antigravity's Gemini models" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>A team with a chief.</b> @Chief staffs workers in their own worktrees and keeps their tree in the rail.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="The rail with @Chief, its workers under it and agents at work" width="62%"></p></td>
<td width="50%" valign="top"><b>Limits across accounts.</b> Session and weekly use for every plan you've added, so work moves before a wall.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="Claude, Codex and Antigravity limits across three accounts" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>On the MacBook notch.</b> Agents at work, asks and permissions wait on the island, one click from an answer.<br><br><img src="docs/assets/readme/notch.webp" alt="The notch island: agents working, asks waiting, a permission, a finished run" width="100%"></td>
<td width="50%" valign="top"><b>Native phone apps.</b> Every host, chat and ask in your pocket, answered with a tap.<br><br><img src="docs/assets/readme/phones.webp" alt="Sikemux on iPhone: the team, a device, a chat and a page" width="100%"></td>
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

- **Native, not a browser in a box.** Rust drawn on the GPU, about 30 MB to download, no Electron and no bundled Chromium.
- **Nothing stops when you quit.** Terminals, agents and processes keep running in the core and come back where you left them.
- **Any machine.** Run chats and terminals on any host on your account. Turn an SSH host into one in a click.

## What else is in the box

- **Agents that see your work.** `@` an agent, `#` an issue, `!` a PR, `+` a file, `&` something from the stash, hand over a terminal selection or a log. Give a chat its own worktree.
- **Your tools, already wired.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, your databases. Sign in once; every agent can use them.
- **A browser on every desk.** Each agent opens, tests and shows pages in its own tabs.
- **Fill forms without sharing secrets.** The Vault keeps logins, API keys, 2FA codes, cards and documents encrypted on your host and fills them into pages without the agent seeing them. In nightly builds for now.
- **A real editor around it.** Code editor, terminals, Git and search, with 450+ themes.

## Is it free?

Yes. Sikemux is free and MIT-licensed, and it needs no account on your own computer. It runs the Claude Code, Codex and other subscriptions you already pay for, or free models if you have none. We don't resell models or take a cut.

**How does it stay alive?** Nothing is for sale today. Sikemux is built by people who use it all day. If we charge later, it will be for things that cost us money to run, such as a machine we host for your agents, sync between your computers, and team features. The app you download stays free and MIT, and the licence means nobody can take that back, us included.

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

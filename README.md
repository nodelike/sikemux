<div align="center">

# Sikemux

**Own your software factory.**

`Open-source agentic infrastructure · MIT`

English · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [Türkçe](README.tr.md)

**Agents build and ship. You make the calls.** A project chief staffs and routes Claude Code, Codex and more across your laptops, servers and phone, with shared rules, peer review, real browser testing and release gates.

Native Rust app on the GPU, about 30 MB, using the plans you already pay for. Free and MIT for Apple Silicon Macs, Windows and Linux.

![Sikemux with a Claude Code agent and its browser tab](docs/screenshots/sikemux-hero.png)

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)
[![Website](https://img.shields.io/badge/website-sikemux.com-a277ff)](https://sikemux.com/?utm_source=github&utm_medium=readme)
[![Docs](https://img.shields.io/badge/docs-docs.sikemux.com-a277ff)](https://docs.sikemux.com)

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Docs](https://docs.sikemux.com) · [Discord](https://discord.gg/UKfmHpF9kX) · [X (@sikemux)](https://x.com/sikemux) · [App Store](https://apps.apple.com/app/sikemux/id6819588876)

</div>

## Install

```bash
curl -fsSL https://sikemux.com/install | sh
```

Or on a Mac with Homebrew:

```bash
brew install --cask nodelike/tap/sikemux
```

On Windows with [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

On a headless server, install just the core:

```bash
curl -fsSL https://sikemux.com/install | sh -s -- --host
```

macOS 11+ on Apple Silicon, Windows 10 22H2+ on x64 and arm64, or Linux on x86_64 and arm64. The `.dmg`, the Windows `.exe` installers, the `.deb` and the AppImage are also on [Releases](https://github.com/nodelike/sikemux/releases/latest).

## Why Sikemux

- **Every agent, side by side.** Claude, Codex, Antigravity, OpenCode, Hermes, Pi and Muse, several at once, each with its own browser tabs.
- **Out of Claude?** The chat carries on in Codex.
- **Agents that see your work.** `@` an agent, `#` an issue, `!` a PR, `+` a file, `&` something from the stash, hand over a terminal selection or a log. Give a chat its own worktree.
- **Your tools, already wired.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, your databases. Sign in once; every agent can use them.
- **Nothing stops when you quit.** Terminals, agents and processes keep running and come back where you left them.
- **Any machine.** Run chats and terminals on any host on your account. Turn an SSH host into one in a click.
- **Fill forms without sharing secrets.** The Vault keeps logins, API keys, 2FA codes, cards and documents encrypted on your host, and Sikemux fills them into web pages without the agent seeing them. In nightly builds for now.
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

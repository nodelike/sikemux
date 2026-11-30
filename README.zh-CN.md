<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### 一个 30 MB 的 Rust 原生应用，为 Claude Code、Codex、Antigravity 和你的整个智能体团队而做。

**没有 Electron。用你自己的订阅。MacBook 刘海上的浮岛，还有原生手机应用。**

*你自己的软件工厂。*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#安装)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#为什么感觉这么快)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · 简体中文 · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Sikemux 里一个 Antigravity 智能体正在工作，侧栏里是它的 Chief 带的团队" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [文档](https://docs.sikemux.com) · [下载](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## 你已经在付费的每个智能体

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

<p align="center">每个智能体都跑在自己的原生驱动上，用你自己的套餐登录。OpenCode 带来它支持的每家服务商的模型，免费模型也包括在内；其他 ACP 智能体也可以手动添加。</p>

## 看它怎么工作

<table>
<tr>
<td width="50%" valign="top"><b>把对话交给另一个智能体。</b> Claude 额度用完了？同一段对话带着上下文，在 Gemini、Codex 或其他任何智能体里继续。<br><br><img src="docs/assets/readme/handoff.webp" alt="一段 Claude 对话交给 Gemini 4 Neon，由它继续完成修复" width="100%"></td>
<td width="50%" valign="top"><b>每种 harness，每个账号。</b> 每段对话单独选择智能体、模型和推理强度，用你哪个账号还有余量就用哪个。<br><br><img src="docs/assets/readme/models.webp" alt="模型菜单从 Claude 切换到 Antigravity 的 Gemini 模型" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>有 Chief 的团队。</b> @Chief 安排工作智能体，各自在自己的 worktree 里干活，并把它们的层级树放在侧栏里。<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="侧栏里的 @Chief，下面是它的工作智能体，智能体们正在工作" width="62%"></p></td>
<td width="50%" valign="top"><b>跨账号的额度。</b> 你添加的每个套餐的会话用量和每周用量都能看到，在撞上上限之前就把工作挪走。<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="三个账号下 Claude、Codex 和 Antigravity 的额度" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>在 MacBook 刘海上。</b> 正在工作的智能体、待回答的提问和权限请求都等在浮岛上，点一下就能回答。<br><br><img src="docs/assets/readme/notch.webp" alt="刘海浮岛：工作中的智能体、等待回答的提问、一个权限请求、一次已完成的运行" width="100%"></td>
<td width="50%" valign="top"><b>原生手机应用。</b> 每台主机、每段对话、每个提问都在你口袋里，点一下就能回答。<br><br><img src="docs/assets/readme/phones.webp" alt="iPhone 上的 Sikemux：团队、一台设备、一段对话和一个页面" width="100%"></td>
</tr>
</table>

## 安装

**macOS**（Apple Silicon，macOS 11 及以上）：从 [Releases](https://github.com/nodelike/sikemux/releases/latest) 下载 `.dmg`，或者

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows**（10 22H2 及以上，x64 和 arm64）：从 [Releases](https://github.com/nodelike/sikemux/releases/latest) 下载 `-setup.exe`，或者用 [Scoop](https://scoop.sh)：

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

安装包还没有代码签名，SmartScreen 可能会弹出警告：点 **更多信息**，再点 **仍要运行**。

**Linux**（x86_64 和 arm64）：脚本会自动选择 `.deb`、Arch 软件包或 AppImage，这些也都在 [Releases](https://github.com/nodelike/sikemux/releases/latest) 上。

```bash
curl -fsSL https://sikemux.com/install | sh
```

同一行命令在 Mac 上也能安装。在没有图形界面的服务器上，用 `sh -s -- --host` 只装核心服务。

**手机**：[App Store 上的 iPhone 版](https://apps.apple.com/app/sikemux/id6819588876)。Android 版正在 Google Play 测试中，尚未公开。

## 为什么感觉这么快

- **原生应用，不是套壳浏览器。** Rust 编写、GPU 渲染，下载约 30 MB，没有 Electron，也不捆绑 Chromium。
- **退出也不会中断。** 终端、智能体和进程在核心服务里继续运行，回来时还在原来的位置。
- **任何一台机器。** 对话和终端可以跑在你账号下的任何一台主机上。一个 SSH 主机，点一下就能变成其中之一。

## 还有哪些功能

- **智能体看得到你的工作。** 用 `@` 提到一个智能体，`#` 一个 issue，`!` 一个 PR，`+` 一个文件，`&` 暂存区里的内容，也可以把终端里选中的文字或一段日志直接交给它。还可以给一段对话单独开一个 worktree。
- **你的工具已经接好。** GitHub、GitLab、Jira、Linear、Slack、Vercel、AWS 和你的数据库。登录一次，所有智能体都能用。
- **每张桌面都有浏览器。** 每个智能体都在自己的标签页里打开、测试和展示网页。
- **填表单，不交出机密。** 保险库（Vault）把账号密码、API 密钥、两步验证码、银行卡和证件文件加密保存在你的主机上，再填进网页，智能体看不到内容。目前仅在 nightly 版本中提供。
- **外面还有一个真正的编辑器。** 代码编辑器、终端、Git 和搜索，外加 450 多套主题。

## 免费吗？

免费。Sikemux 是 MIT 开源软件，在你自己的电脑上使用不需要注册账号。它用的是你已经在付费的 Claude Code、Codex 等订阅；没有订阅的话，也可以用免费模型。我们不转售模型，也不抽成。

**那它靠什么活下去？** 目前没有任何收费项目。做 Sikemux 的人自己每天都在用它。将来如果收费，收的会是需要我们花钱运行的东西，比如替你的智能体托管的机器、多台电脑之间的同步，以及团队功能。你下载的应用会一直免费、MIT 开源，许可证保证了谁都收不回去，包括我们自己。

## 从源码构建

需要 [Rust](https://www.rust-lang.org/tools/install)、Node.js 22 及以上和 [pnpm](https://pnpm.io/)。

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

目录结构和检查方式见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 许可证

[MIT](LICENSE) © nodelike。“Sikemux” 名称及其标志是 nodelike 的商标。

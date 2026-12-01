<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### 一个极速工作区，汇聚你的所有项目和 AI 编程智能体。

**并行运行 Claude Code、Codex、Antigravity 等更多智能体——使用你自己的订阅，自带内置浏览器、MacBook 刘海浮岛和原生手机应用。**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#安装)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#为什么感觉这么快)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[下载](#安装)** · **[文档 →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · 简体中文 · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Sikemux Rust 原生工作台：中央展示 GPU 粒子迎新画布与输入框，左侧为多主机项目与主机栏，右侧由 @Chief 调度并行智能体并显示实时配额条" width="100%">

</div>

## 你已经在付费的每个智能体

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

<p align="center">每个智能体都跑在自己的原生驱动上，直接用你现有的套餐登录。OpenCode 带来它支持的每家服务商的模型，免费模型也包括在内；其他 ACP（Agent Client Protocol）智能体也可以手动添加。</p>

## 功能亮点

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief 与并行 Worktree</h3>
<p>把目标交给 <code>@Chief</code>，让它把任务拆分给 Claude、Codex 和 Gemini 智能体，各自跑在独立的 git worktree 和端口里。在实时树形侧栏中查看每条分支和状态，随时点进任意对话。</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief 将结账修复任务拆分给独立 git worktree 中的 Claude、Codex 和 Gemini 智能体，右侧显示实时智能体树" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>聊天界面与原生终端一键切换</h3>
<p>任意 Claude Code 或 Codex 会话都能在 Sikemux 简洁的聊天界面与智能体自带的原生终端 TUI 之间一键切换——未发送的草稿和完整对话上下文都会原封不动带过去。</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="同一个 @Wren 会话在 Sikemux GUI 聊天模式与原生 Claude Code 终端 TUI 模式下的对比" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>跨智能体无缝交接</h3>
<p>改到一半撞上额度上限，或者想换个模型看看？把进行中的对话连同完整上下文，从 Claude 直接交给 Gemini、Codex 或 OpenCode，就在同一条线程里继续。</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="实时对话中从 claude-opus-5-5 交接到 Gemini 4 Neon 并继续编写属性测试的分割线" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>多账号与实时额度</h3>
<p>在一个面板里追踪你添加的所有个人、工作和团队账号的会话与每周额度条——覆盖 Claude、Codex、Antigravity 等，在撞上上限之前就把任务切走。</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">额度监控</a> · <a href="https://docs.sikemux.com/agents/supported">支持的智能体 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="个人、工作和团队 Claude 账号以及 Codex Pro 和 Antigravity 的实时会话与每周额度条" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>内置浏览器与多配置档案</h3>
<p>每个智能体旁边都配有一台原生 WebKit 浏览器，可为工作、个人与 QA 分别保留独立登录态的档案。智能体可并行操作标签页、读取控制台和网络日志，不用反复重新登录。</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">浏览器档案</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="@Wren 对话旁的内置 WebKit 浏览器，展开的浏览器档案切换器显示 Default、Work、Personal 和 Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook 刘海浮岛</h3>
<p>正在工作的智能体、待处理的审批与提问、一键权限确认都常驻在 MacBook 刘海上——切在任何应用里都能直接放行命令或回复问题，不打断心流。</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="macOS 菜单栏中的 MacBook 刘海浮岛动图，展示 @Otter 权限确认、紧凑实时状态与完成通知" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>原生连接器与生产环境审批门禁</h3>
<p>原生接入 GitHub、Linear、Slack、AWS、Cloudflare、Jira、Vercel、Bitbucket、SigNoz、Rundeck 与你的数据库——使用你自己的登录态，并为生产环境写入加上审批门禁。</p>
<p><a href="https://docs.sikemux.com/agents/connectors">连接器</a> · <a href="https://docs.sikemux.com/agents/playbook#places">生产门禁 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="已连接的 Cloudflare、数据库、GitHub、Jira、Linear 与 Slack 集成，并配有实时生产部署审批门禁" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>加密保险库（盲填）</h3>
<p>用 AES-256-GCM 在本地加密保存账号密码、2FA 验证码、API 密钥、银行卡以及 1Password <code>op://</code> 引用。经你审批后，由主机直接把机密盲填进网页表单，智能体全程看不到原始密钥。<em>（仅 Nightly 版本）</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">保险库</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="加密保险库：存放 1Password 引用、密封的 AWS 部署密钥和脱敏 Stripe 登录信息，用于零暴露盲填" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>交互式产物页</h3>
<p>智能体直接在标签页里生成可交互的 HTML 仪表盘、延迟图表、架构图和 UI 原型——在对话旁查看真实数据，置顶重要页面，或生成链接分享。</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">文档 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="在 @Wren 对话旁标签页中打开的 Checkout p95 延迟 SigNoz 交互式仪表盘产物页" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>原生手机应用与多主机联动</h3>
<p>把你的 Mac、Linux 服务器和 SSH 主机连进同一个工作区。智能体需要你拍板时，原生 iPhone 和 Android 应用会即时推送提醒，在口袋里点一下就能审批并继续推进。</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">手机端</a> · <a href="https://docs.sikemux.com/getting-started/hosts">多主机 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="原生 iPhone 应用显示 MacBook Pro 的待审批请求，背景为已连接多台 Mac 与 Linux 主机的桌面工作区" width="100%"></a>
</td>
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

**手机**：[App Store 上的 iPhone 版](https://apps.apple.com/app/sikemux/id6819588876)。Android 版正在 Google Play 测试中（beta），尚未公开。

## 为什么感觉这么快

- **原生 Rust，不是套壳浏览器。** 基于 GPUI 进行 GPU 渲染，下载约 30 MB——没有 Electron，不捆绑 Chromium，几十个智能体同时流式输出依然丝滑。
- **退出也不会中断。** 终端、智能体和开发进程在后台核心服务里继续运行，回来时还在原来的位置。
- **外面是一整个真正的工作台。** 原生代码编辑器、终端、Git diff、项目搜索、`@` 智能体 / `#` issue / `!` PR / `+` 文件引用，以及 450 多套主题——全都不必离开这个窗口。

## 免费吗？

免费。Sikemux 是 MIT 开源软件，在你自己的电脑上使用不需要注册账号。它用的是你已经在付费的 Claude Code、Codex、Antigravity 等订阅；没有订阅的话，也可以用免费模型。我们不转售模型，也不抽成。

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

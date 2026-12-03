<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### 모든 프로젝트와 AI 코딩 에이전트를 위한 하나의 빠른 워크스페이스.

**Claude Code, Codex, Antigravity 등을 나란히 실행 — 내 구독 그대로, 내장 브라우저, MacBook 노치 아일랜드, 네이티브 모바일 앱까지.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#설치)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#왜-빠르게-느껴질까)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[다운로드](#설치)** · **[문서 →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · 한국어 · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="중앙의 GPU 사이매틱스 새 채팅 캔버스와 입력창, 왼쪽의 멀티 호스트 프로젝트·호스트 레일, 오른쪽의 @Chief 병렬 에이전트와 실시간 할당량 바가 보이는 Sikemux 네이티브 Rust 워크벤치" width="100%">

</div>

## 이미 결제하고 있는 모든 에이전트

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

<p align="center">각 에이전트는 자체 네이티브 드라이버로 실행되며 기존 요금제로 로그인합니다. OpenCode는 지원하는 모든 제공자의 모델을 무료 모델까지 포함해 가져오며, 다른 ACP(Agent Client Protocol) 에이전트도 직접 추가할 수 있습니다.</p>

## 주요 기능

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief와 병렬 Worktree</h3>
<p><code>@Chief</code>에게 목표를 주면 각각 독립된 git worktree와 포트를 가진 Claude, Codex, Gemini 워커들에게 작업을 나눠 맡깁니다. 실시간 레일 트리에서 모든 브랜치와 상태를 한눈에 보고, 원하는 워커 채팅으로 바로 들어가세요.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="실시간 에이전트 트리 옆에서 독립된 git worktree의 Claude, Codex, Gemini 워커들에게 결제 수정을 분배하는 @Chief" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>채팅 UI 또는 네이티브 터미널</h3>
<p>Claude Code나 Codex 세션을 클릭 한 번으로 Sikemux의 깔끔한 채팅 UI와 에이전트 본연의 터미널 TUI 사이에서 전환하세요. 작성 중인 초안과 전체 대화 내용이 그대로 따라옵니다.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="Sikemux GUI 채팅 모드와 원본 Claude Code 터미널 TUI 모드로 함께 보여 주는 동일한 @Wren 세션" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>에이전트 간 대화 넘기기</h3>
<p>수정 도중 사용량 한도에 걸렸거나 다른 모델의 시각이 필요한가요? 진행 중인 대화를 맥락 그대로 Claude에서 Gemini, Codex, OpenCode로 같은 스레드 안에서 바로 넘기세요.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="claude-opus-5-5에서 Gemini 4 Neon으로의 Context handoff 구분선과 속성 테스트를 이어 가는 실시간 채팅 스레드" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>모든 계정과 실시간 한도</h3>
<p>추가한 개인, 업무, 팀 계정 전반(Claude, Codex, Antigravity 등)의 세션 및 주간 할당량 막대를 실시간으로 추적해 한도에 막히기 전에 작업을 옮길 수 있습니다.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">한도</a> · <a href="https://docs.sikemux.com/agents/supported">지원 에이전트 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="개인, 업무, 팀 Claude 계정과 Codex Pro, Antigravity의 실시간 세션 및 주간 사용량 막대" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>내장 브라우저와 프로필</h3>
<p>모든 에이전트 채팅 옆에 네이티브 WebKit 브라우저가 열리며, Work, Personal, QA별로 로그인된 프로필을 분리해 둘 수 있습니다. 에이전트가 탭을 병렬로 조작하고 콘솔·네트워크 로그를 읽으며, 다시 로그인할 필요가 없습니다.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">브라우저 프로필</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="@Wren 채팅 옆에 열린 내장 WebKit 브라우저와 Default, Work, Personal, Staging QA가 표시된 브라우저 프로필 전환기" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook 노치 아일랜드</h3>
<p>실시간 에이전트 활동, 대기 중인 승인과 질문, 원클릭 권한 확인이 MacBook 노치에 자리합니다. 다른 앱을 쓰는 중에도 흐름을 끊지 않고 명령을 허용하거나 질문에 답하세요.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="macOS 메뉴 막대에서 @Otter 권한 승인, 컴팩트 실시간 상태, 완료 알림을 보여 주는 애니메이션 MacBook 노치 아일랜드" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>커넥터와 프로덕션 승인 게이트</h3>
<p>GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck, 데이터베이스를 네이티브 도구로 연결합니다. 내 로그인을 그대로 쓰고 프로덕션 쓰기 작업에는 승인 게이트를 걸 수 있습니다.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">커넥터</a> · <a href="https://docs.sikemux.com/agents/playbook#places">프로덕션 게이트 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="연결된 Cloudflare, Database, GitHub, Jira, Linear, Slack 연동과 실시간 프로덕션 배포 승인 게이트" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>암호화 Vault (블라인드 자동 입력)</h3>
<p>로그인 정보, 2FA 코드, API 키, 카드, 1Password <code>op://</code> 참조를 AES-256-GCM으로 로컬에 암호화해 보관합니다. 승인 게이트를 거쳐 브라우저 양식에 직접 채워 넣으므로 에이전트는 원본 비밀을 절대 볼 수 없습니다. <em>(Nightly 빌드 전용)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="비노출 블라인드 자동 입력을 위해 1Password 참조, 봉인된 AWS 배포 키, 마스킹된 Stripe 로그인을 저장한 암호화 Vault" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>인터랙티브 아티팩트</h3>
<p>에이전트가 라이브 HTML 대시보드, 지연 시간 차트, 아키텍처 다이어그램, UI 목업을 탭 안에 바로 띄워 줍니다. 채팅 옆에서 실제 데이터를 살펴보고, 중요한 화면을 고정하거나 링크로 공유하세요.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">문서 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="@Wren 채팅 옆 탭에 열린 인터랙티브 Checkout p95 latency SigNoz 대시보드 아티팩트" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>네이티브 모바일 앱과 멀티 호스트</h3>
<p>Mac, Linux 서버, SSH 호스트를 하나의 워크스페이스로 연결하세요. 에이전트가 승인을 요청하면 네이티브 iPhone·Android 앱으로 알림이 오며, 주머니에서 바로 승인하고 배포를 이어 갈 수 있습니다.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">모바일</a> · <a href="https://docs.sikemux.com/getting-started/hosts">호스트 →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Mac과 Linux 호스트가 연결된 멀티 호스트 데스크톱 위에 MacBook Pro의 대기 중 Asks를 보여 주는 네이티브 iPhone 앱" width="100%"></a>
</td>
</tr>
</table>

## 설치

**macOS** (Apple Silicon, macOS 11+): [Releases](https://github.com/nodelike/sikemux/releases/latest)에서 `.dmg`를 내려받거나

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 및 arm64): [Releases](https://github.com/nodelike/sikemux/releases/latest)의 `-setup.exe` 또는 [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

설치 프로그램은 아직 코드 서명이 되어 있지 않아 SmartScreen이 경고할 수 있습니다. **추가 정보**를 누른 뒤 **실행**을 선택하세요.

**Linux** (x86_64 및 arm64): 스크립트가 `.deb`, Arch 패키지, AppImage 중 하나를 고릅니다. 모두 [Releases](https://github.com/nodelike/sikemux/releases/latest)에도 있습니다.

```bash
curl -fsSL https://sikemux.com/install | sh
```

같은 명령으로 Mac에도 설치됩니다. 헤드리스 서버에는 `sh -s -- --host`로 코어만 설치하세요.

**모바일**: [App Store의 iPhone 앱](https://apps.apple.com/app/sikemux/id6819588876). Android는 Google Play에서 테스트 중(beta)이며 아직 공개되지 않았습니다.

## 왜 빠르게 느껴질까

- **상자에 담긴 브라우저가 아닌 네이티브 Rust.** GPUI로 GPU 렌더링하며 다운로드 크기는 약 30 MB입니다. Electron도 번들 Chromium도 없어 수십 개의 에이전트가 동시에 스트리밍해도 쾌적합니다.
- **앱을 종료해도 아무것도 멈추지 않습니다.** 터미널, 에이전트, 개발 프로세스는 백그라운드 코어에서 계속 실행되고 떠났던 그 자리로 돌아옵니다.
- **제대로 된 워크벤치까지 한 창에.** 네이티브 코드 에디터, 터미널, Git diff, 프로젝트 검색, `@` 에이전트 / `#` 이슈 / `!` PR / `+` 파일 멘션, 그리고 450개 이상의 테마를 창 밖으로 나가지 않고 쓸 수 있습니다.

## 무료인가요?

네. Sikemux는 무료이며 MIT 라이선스이고, 내 컴퓨터에서는 계정이 필요 없습니다. 이미 결제하고 있는 Claude Code, Codex, Antigravity 등의 구독으로 실행되며, 구독이 없다면 무료 모델로 실행됩니다. 저희는 모델을 재판매하거나 수수료를 받지 않습니다.

**그럼 어떻게 유지되나요?** 현재 판매하는 것은 없습니다. Sikemux는 하루 종일 이것을 쓰는 사람들이 만듭니다. 나중에 비용을 받게 된다면, 에이전트를 위해 저희가 호스팅하는 머신, 컴퓨터 간 동기화, 팀 기능처럼 저희에게 운영 비용이 드는 것에 대해서일 것입니다. 내려받는 앱은 계속 무료이며 MIT로 남고, 라이선스 덕분에 저희를 포함해 누구도 이를 되돌릴 수 없습니다.

## 소스에서 빌드

[Rust](https://www.rust-lang.org/tools/install), Node.js 22+, [pnpm](https://pnpm.io/)이 필요합니다.

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

디렉터리 구조와 검사 항목은 [CONTRIBUTING.md](CONTRIBUTING.md)를 참고하세요.

## 라이선스

[MIT](LICENSE) © nodelike. "Sikemux"와 그 로고는 nodelike의 상표입니다.

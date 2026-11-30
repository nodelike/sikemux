<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Claude Code, Codex, Antigravity와 에이전트 팀 전체를 위한 30 MB 네이티브 Rust 앱.

**Electron 없음. 내 구독 그대로. MacBook 노치 아일랜드와 네이티브 모바일 앱.**

*나만의 소프트웨어 팩토리를 소유하세요.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#설치)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#왜-빠르게-느껴질까)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · 한국어 · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="작업 중인 Antigravity 에이전트와 레일에 표시된 치프의 팀이 보이는 Sikemux" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [문서](https://docs.sikemux.com) · [다운로드](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## 이미 결제하고 있는 모든 에이전트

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

<p align="center">각 에이전트는 자체 네이티브 드라이버로 실행되고, 내 요금제로 로그인합니다. OpenCode는 지원하는 모든 제공자의 모델을 무료 모델까지 포함해 가져오며, 다른 ACP 에이전트도 직접 추가할 수 있습니다.</p>

## 실제로 보기

<table>
<tr>
<td width="50%" valign="top"><b>채팅을 다른 에이전트에게 넘기세요.</b> Claude 한도가 끝났나요? 같은 채팅이 맥락을 유지한 채 Gemini, Codex 등 다른 에이전트에서 이어집니다.<br><br><img src="docs/assets/readme/handoff.webp" alt="Gemini 4 Neon에게 넘겨져 수정을 이어 가는 Claude 채팅" width="100%"></td>
<td width="50%" valign="top"><b>모든 하네스, 모든 계정.</b> 채팅마다 에이전트, 모델, 추론 강도를 고르고, 여유가 있는 계정에서 실행하세요.<br><br><img src="docs/assets/readme/models.webp" alt="Claude에서 Antigravity의 Gemini 모델로 전환하는 모델 메뉴" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>치프가 이끄는 팀.</b> @Chief가 각자의 worktree에서 일할 워커를 배치하고, 그 트리를 레일에 보여 줍니다.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="@Chief와 그 아래의 워커들, 작업 중인 에이전트가 보이는 레일" width="62%"></p></td>
<td width="50%" valign="top"><b>계정 전체의 한도.</b> 추가한 모든 요금제의 세션 및 주간 사용량을 보여 주므로, 한도에 막히기 전에 작업을 옮길 수 있습니다.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="세 계정에 걸친 Claude, Codex, Antigravity 한도" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>MacBook 노치 위에서.</b> 작업 중인 에이전트, 질문, 권한 요청이 아일랜드에서 기다리고, 클릭 한 번이면 답할 수 있습니다.<br><br><img src="docs/assets/readme/notch.webp" alt="노치 아일랜드: 작업 중인 에이전트, 대기 중인 질문, 권한 요청, 끝난 실행" width="100%"></td>
<td width="50%" valign="top"><b>네이티브 모바일 앱.</b> 모든 호스트와 채팅, 질문이 주머니 속에. 탭 한 번으로 답하세요.<br><br><img src="docs/assets/readme/phones.webp" alt="iPhone의 Sikemux: 팀, 기기, 채팅, 페이지" width="100%"></td>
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

**모바일**: [App Store의 iPhone 앱](https://apps.apple.com/app/sikemux/id6819588876). Android는 Google Play에서 테스트 중이며 아직 공개되지 않았습니다.

## 왜 빠르게 느껴질까

- **상자에 담긴 브라우저가 아닌 네이티브.** GPU로 그리는 Rust, 다운로드 약 30 MB, Electron도 번들된 Chromium도 없습니다.
- **앱을 종료해도 아무것도 멈추지 않습니다.** 터미널, 에이전트, 프로세스는 코어에서 계속 실행되고, 떠났던 그 자리로 돌아옵니다.
- **어떤 머신에서든.** 계정에 연결된 어느 호스트에서든 채팅과 터미널을 실행하세요. SSH 호스트는 클릭 한 번으로 그런 호스트로 바꿀 수 있습니다.

## 그 밖에 들어 있는 것

- **작업을 보는 에이전트.** `@`로 에이전트, `#`로 이슈, `!`로 PR, `+`로 파일, `&`로 stash의 항목을 넣고, 터미널 선택 영역이나 로그를 넘겨주세요. 채팅마다 자체 worktree를 줄 수 있습니다.
- **이미 연결된 도구.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, 그리고 데이터베이스. 한 번 로그인하면 모든 에이전트가 사용할 수 있습니다.
- **모든 데스크에 브라우저.** 각 에이전트가 자신의 탭에서 페이지를 열고, 테스트하고, 보여 줍니다.
- **비밀을 공유하지 않고 양식 채우기.** Vault는 로그인 정보, API 키, 2FA 코드, 카드, 문서를 호스트에 암호화해 보관하고, 에이전트가 보지 못하게 페이지에 채워 넣습니다. 지금은 nightly 빌드에서만 제공됩니다.
- **제대로 된 에디터까지.** 코드 에디터, 터미널, Git, 검색, 그리고 450개 이상의 테마.

## 무료인가요?

네. Sikemux는 무료이며 MIT 라이선스이고, 내 컴퓨터에서는 계정이 필요 없습니다. 이미 결제하고 있는 Claude Code, Codex 등의 구독으로 실행되며, 구독이 없다면 무료 모델로 실행됩니다. 저희는 모델을 재판매하거나 수수료를 받지 않습니다.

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

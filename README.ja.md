<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Claude Code、Codex、Antigravity、そしてエージェントチーム全体のための、30 MB の Rust 製ネイティブアプリ。

**Electron なし。自分のサブスクリプションで。MacBook のノッチアイランドとネイティブのスマホアプリ。**

*自前のソフトウェア工場。*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#インストール)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#速さの理由)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · 日本語 · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Antigravity のエージェントが作業中の Sikemux。レールにはチーフのチーム" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [ドキュメント](https://docs.sikemux.com) · [ダウンロード](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## 契約中のエージェントをすべて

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

<p align="center">それぞれが専用のネイティブドライバーで動き、あなた自身のプランでサインインします。OpenCode なら、対応するすべてのプロバイダーのモデルを無料のものも含めて使えます。そのほかの ACP エージェントも手動で追加できます。</p>

## 動いているところ

<table>
<tr>
<td width="50%" valign="top"><b>チャットを別のエージェントに引き継ぐ。</b> Claude の上限に達したら？ 同じチャットがコンテキストごと Gemini、Codex などで続きます。<br><br><img src="docs/assets/readme/handoff.webp" alt="Claude のチャットを Gemini 4 Neon に引き継ぎ、修正の続きを進めているところ" width="100%"></td>
<td width="50%" valign="top"><b>どのハーネスも、どのアカウントも。</b> エージェント、モデル、推論の強さをチャットごとに選び、空きのあるアカウントで動かせます。<br><br><img src="docs/assets/readme/models.webp" alt="モデルメニューを Claude から Antigravity の Gemini モデルに切り替えているところ" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>チーフのいるチーム。</b> @Chief がワーカーを集めてそれぞれ専用の worktree で作業させ、そのツリーをレールに表示します。<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="@Chief とその下のワーカー、作業中のエージェントが並ぶレール" width="62%"></p></td>
<td width="50%" valign="top"><b>アカウントをまたいだ上限。</b> 追加したすべてのプランについてセッションと週の使用量がわかるので、上限に当たる前に作業を移せます。<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="3 つのアカウントにまたがる Claude、Codex、Antigravity の上限" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>MacBook のノッチに。</b> 作業中のエージェント、質問、権限の確認がアイランドで待ち、ワンクリックで答えられます。<br><br><img src="docs/assets/readme/notch.webp" alt="ノッチアイランド：作業中のエージェント、待っている質問、権限の確認、完了した実行" width="100%"></td>
<td width="50%" valign="top"><b>ネイティブのスマホアプリ。</b> すべてのホスト、チャット、質問がポケットの中に。タップひとつで答えられます。<br><br><img src="docs/assets/readme/phones.webp" alt="iPhone の Sikemux：チーム、デバイス、チャット、ページ" width="100%"></td>
</tr>
</table>

## インストール

**macOS**（Apple Silicon、macOS 11 以降）：[Releases](https://github.com/nodelike/sikemux/releases/latest) から `.dmg` をダウンロードするか、次のコマンドで入れます。

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows**（10 22H2 以降、x64 と arm64）：[Releases](https://github.com/nodelike/sikemux/releases/latest) の `-setup.exe`、または [Scoop](https://scoop.sh) で入れます。

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

インストーラーはまだコード署名されていないため、SmartScreen が警告を出すことがあります。**詳細情報** を選び、**実行** を押してください。

**Linux**（x86_64 と arm64）：スクリプトが `.deb`、Arch のパッケージ、AppImage から合うものを選びます。どれも [Releases](https://github.com/nodelike/sikemux/releases/latest) にもあります。

```bash
curl -fsSL https://sikemux.com/install | sh
```

同じコマンドで Mac にも入れられます。画面のないサーバーには、`sh -s -- --host` でコアだけを入れられます。

**スマホ**：[App Store の iPhone 版](https://apps.apple.com/app/sikemux/id6819588876)。Android 版は Google Play でテスト中で、まだ公開されていません。

## 速さの理由

- **ネイティブで、ブラウザの詰め合わせではない。** GPU で描画する Rust 製で、ダウンロードは約 30 MB。Electron も同梱の Chromium もありません。
- **閉じても何も止まらない。** ターミナル、エージェント、プロセスはコアで動き続け、戻ってきたときには元の場所にあります。
- **どのマシンでも。** チャットとターミナルは、あなたのアカウントにあるどのホストでも動かせます。SSH ホストもワンクリックでホストにできます。

## ほかにできること

- **エージェントがあなたの作業を見られる。** `@` でエージェント、`#` で issue、`!` で PR、`+` でファイル、`&` でスタッシュの中身を渡せます。ターミナルで選択したテキストやログもそのまま渡せます。チャットごとに専用の worktree も用意できます。
- **いつものツールが最初からつながっている。** GitHub、GitLab、Jira、Linear、Slack、Vercel、AWS、そしてあなたのデータベース。一度サインインすれば、どのエージェントも使えます。
- **どのデスクにもブラウザ。** 各エージェントが自分のタブでページを開き、テストし、見せてくれます。
- **秘密を渡さずにフォーム入力。** Vault はログイン情報、API キー、2 段階認証コード、カード、書類をホスト上に暗号化して保管し、エージェントに中身を見せないままウェブページに入力します。今のところ nightly ビルドのみです。
- **まわりには本物のエディタ。** コードエディタ、ターミナル、Git、検索、そして 450 種類以上のテーマ。

## 無料ですか？

はい。Sikemux は無料で MIT ライセンスです。自分のパソコンで使うだけならアカウントも要りません。すでに支払っている Claude Code や Codex などのサブスクリプションをそのまま使い、何も契約していなければ無料のモデルも使えます。私たちはモデルを再販せず、手数料も取りません。

**どうやって続けていくの？** 今のところ売っているものはありません。Sikemux は、毎日一日中これを使っている人たちが作っています。将来お金をいただくとしたら、私たちに運用コストがかかるもの、たとえばエージェント用にこちらでホストするマシン、パソコン間の同期、チーム向けの機能です。ダウンロードするアプリは無料で MIT のままで、ライセンスがある以上、誰にも（私たち自身にも）それを取り消すことはできません。

## ソースからビルド

[Rust](https://www.rust-lang.org/tools/install)、Node.js 22 以降、[pnpm](https://pnpm.io/) が必要です。

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

構成とチェックの方法は [CONTRIBUTING.md](CONTRIBUTING.md) を見てください。

## ライセンス

[MIT](LICENSE) © nodelike。「Sikemux」の名称とロゴは nodelike の商標です。
